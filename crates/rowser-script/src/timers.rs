//! Event-loop v0: promise-job flushing and the timer queue over the JS seam
//! (docs/decisions.md D56, leg 48).
//!
//! The seam's first host bindings live here: `setTimeout`/`clearTimeout`
//! and `setInterval`/`clearInterval` as non-constructible globals, backed
//! by a hidden timer store in the realm (nextId/clock/entries), and the
//! host-driven virtual clock the windowed shell's event loop drives (leg
//! 66, D74 — the tick advances it against wall time, fires the due timers,
//! and arms its next wake from [`JsEngine::next_timer_deadline`]). Firing
//! is deadline-ordered (ties in registration order, the HTML timer-task
//! order), the due set is snapshotted before firing, and promise jobs
//! drain between callbacks (the event-loop order). A repeating timer
//! (`setInterval`, leg 84/D92) re-arms its deadline (deadline + interval)
//! instead of being consumed, so the same tick drives the repetition with
//! no shell change. Extra arguments beyond the delay ride the callback
//! (leg 111, D119 — the string form ignores them; the source compiles as a
//! classic script). The `queueMicrotask` global (leg 109, D117) enqueues
//! its callback onto the same microtask FIFO the promise jobs ride — the
//! probe-measured browser interleave shape — with no new drain point. Every
//! failure stays fail-closed on the
//! [`ScriptError`](crate::ScriptError) taxonomy — nothing panics, and no
//! vendored-engine type crosses this crate's API.

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    Source,
    job::{Job, PromiseJob},
    object::{ObjectInitializer, builtins::JsArray},
    property::{Attribute, PropertyKey},
};

use crate::engine::{JsEngine, ScriptError, classify};

/// Maps a vendored-engine failure onto the seam taxonomy ([`classify`] in
/// the engine module, by value — the timer bindings own every error they
/// map; D55's taxonomy, D56's call sites).
fn seam_error(error: JsError) -> ScriptError {
    classify(&error)
}

/// The hidden global property carrying the timer store (nextId/clock/
/// entries). Page script could inspect or tamper with it — the v0 realm has
/// no isolation beyond the seam (recorded D56 refinement).
const STORE_PROPERTY: &str = "__rowser_script_timer_store";

/// Installs the timer store and the `setTimeout`/`clearTimeout` globals into
/// a fresh realm. Called from [`JsEngine::new`](crate::JsEngine::new);
/// fail-closed — a construction failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let entries = ObjectInitializer::new(context).build();
    let store = ObjectInitializer::new(context)
        .property(JsString::from("nextId"), 1u32, Attribute::all())
        .property(JsString::from("clock"), 0u64, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .build();
    context
        .global_object()
        .set(JsString::from(STORE_PROPERTY), store, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;

    context
        .register_global_builtin_callable(
            JsString::from("setTimeout"),
            2,
            NativeFunction::from_fn_ptr(set_timeout_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    context
        .register_global_builtin_callable(
            JsString::from("clearTimeout"),
            2,
            NativeFunction::from_fn_ptr(clear_timeout_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    context
        .register_global_builtin_callable(
            JsString::from("setInterval"),
            2,
            NativeFunction::from_fn_ptr(set_interval_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    // `clearInterval` is interchangeable with `clearTimeout` in the browser
    // (one id space, one entry store) — the same deletion shim serves both.
    context
        .register_global_builtin_callable(
            JsString::from("clearInterval"),
            2,
            NativeFunction::from_fn_ptr(clear_timeout_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    context
        .register_global_builtin_callable(
            JsString::from("queueMicrotask"),
            1,
            NativeFunction::from_fn_ptr(queue_microtask_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

impl JsEngine {
    /// Sets the virtual clock (milliseconds since realm start) the timer
    /// queue fires against. The clock is host-driven: the shell's event loop
    /// advances it (wall time today, whatever it needs later); page script
    /// never does. Fail-closed on a malformed store (a [`ScriptError`]
    /// mapping of the realm's own failure — the store is ours to write).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("var fired = 0; setTimeout(function () { fired = 1; }, 50);")
    ///     .expect("valid source");
    /// engine.set_clock(50).expect("the clock advances");
    /// assert_eq!(engine.run_due_timers().expect("the timer fires"), 1);
    /// ```
    pub fn set_clock(&mut self, milliseconds: u64) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let store = timer_store(context).map_err(seam_error)?;
        store
            .set(
                JsString::from("clock"),
                JsValue::from(milliseconds),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(())
    }

    /// Fires every timer whose deadline has arrived at the current virtual
    /// clock, and returns how many ran.
    ///
    /// The due set is snapshotted before firing (a timer scheduled during the
    /// pass waits for the next one), entries fire in deadline order with ties
    /// in registration order, and promise jobs drain between callbacks (the
    /// event-loop order). A one-shot entry (`setTimeout`) is consumed before
    /// firing — a throwing callback is spent, like a browser's timer task; a
    /// repeating entry (`setInterval`, leg 84/D92) re-arms its deadline
    /// (deadline + interval) before firing, so the repetition survives a
    /// throwing callback. A callback that throws ends the pass with the
    /// error, and the remaining due timers stay queued for the next pass
    /// (browsers report-and-continue; the v0 seam fails closed — recorded
    /// D56 refinement).
    ///
    /// A string-form entry's source (leg 110, D118) compiles as a classic
    /// script — the source's `this` is the global object — and a
    /// non-compiling source fails the pass closed as a syntax error (the
    /// browser reports and continues; the v0 seam fails closed, recorded).
    ///
    /// A callable entry's extra arguments (leg 111, D119 — the arguments
    /// beyond the delay) ride the callback; a string-form entry ignores them
    /// (the source compiles as a classic script — no argument surface).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("var fired = 0; setTimeout(function () { fired = 1; }, 100);")
    ///     .expect("valid source");
    /// assert_eq!(engine.run_due_timers().expect("nothing due yet"), 0);
    /// engine.set_clock(100).expect("the clock advances");
    /// assert_eq!(engine.run_due_timers().expect("the timer fires"), 1);
    /// engine
    ///     .evaluate("setTimeout(\"done = 1;\", 50);")
    ///     .expect("valid source");
    /// engine.set_clock(150).expect("the clock advances");
    /// assert_eq!(engine.run_due_timers().expect("the string-form timer fires"), 1);
    /// assert_eq!(
    ///     engine.evaluate("done").expect("valid source"),
    ///     rowser_script::ScriptValue::Number(1.0)
    /// );
    /// engine
    ///     .evaluate("var got = ''; setTimeout(function (a, b) { got = a + b; }, 10, 'x', 'y');")
    ///     .expect("valid source");
    /// engine.set_clock(160).expect("the clock advances");
    /// assert_eq!(engine.run_due_timers().expect("the extra-args timer fires"), 1);
    /// assert_eq!(
    ///     engine.evaluate("got").expect("valid source"),
    ///     rowser_script::ScriptValue::String("xy".to_owned())
    /// );
    /// ```
    pub fn run_due_timers(&mut self) -> Result<u32, ScriptError> {
        let context = &mut self.context;
        let store = timer_store(context).map_err(seam_error)?;
        let clock = read_clock(&store, context).map_err(seam_error)?;
        let entries = entries_object(&store, context).map_err(seam_error)?;

        let due = collect_due_entries(&entries, clock, context).map_err(seam_error)?;

        let this = JsValue::from(context.global_object());
        let mut fired = 0u32;
        for (deadline, id, callback) in due {
            // A repeating timer (`setInterval`) re-arms its deadline instead
            // of being consumed; a one-shot timer (`setTimeout`) is spent
            // before firing, like a browser's timer task.
            let entry = entries
                .get(JsString::from(id.to_string()), context)
                .map_err(seam_error)?
                .as_object();
            let repeating = match entry.as_ref() {
                Some(entry) => entry
                    .get(JsString::from("repeat"), context)
                    .map_err(seam_error)?
                    .as_boolean()
                    .unwrap_or(false),
                None => false,
            };
            if repeating {
                // Re-arm: the entry stays, its deadline moves to
                // deadline + interval (a malformed/negative interval reads
                // as zero — the fail-toward-inert tamper class).
                if let Some(entry) = entry.as_ref() {
                    let interval = entry
                        .get(JsString::from("interval"), context)
                        .map_err(seam_error)?
                        .to_number(context)
                        .map_err(seam_error)?;
                    let interval = if interval.is_finite() && interval > 0.0 {
                        interval as u64
                    } else {
                        0
                    };
                    entry
                        .set(
                            JsString::from("due"),
                            JsValue::from(deadline.saturating_add(interval)),
                            true,
                            context,
                        )
                        .map_err(seam_error)?;
                }
            } else {
                entries
                    .delete_property_or_throw(JsString::from(id.to_string()), context)
                    .map_err(seam_error)?;
            }
            // The string form (leg 110, D118 — probe-settled): the browser
            // compiled the source as a classic script at firing time; the
            // source's `this` is the global object (the script-scope
            // `this`). A non-compiling source fails the pass closed as the
            // realm's syntax classification; a throwing source as a runtime
            // error (browsers report-and-continue — the D56 posture,
            // recorded).
            if let Some(source) = callback.as_string() {
                let source = source.to_std_string_lossy();
                context
                    .eval(Source::from_bytes(source.as_str()))
                    .map_err(seam_error)?;
            } else {
                let callable = callback
                    .as_callable()
                    .ok_or_else(|| {
                        JsError::from_native(
                            JsNativeError::typ()
                                .with_message("a scheduled timer callback is no longer callable"),
                        )
                    })
                    .map_err(seam_error)?;
                // The extra arguments ride the entry (leg 111, D119 — the
                // probe-measured browser shape): the callback receives them.
                let args_list = read_entry_args(entry.as_ref(), context).map_err(seam_error)?;
                callable
                    .call(&this, &args_list, context)
                    .map_err(seam_error)?;
            }
            // The event-loop order: microtasks drain between timer callbacks.
            context.run_jobs().map_err(seam_error)?;
            fired += 1;
        }
        Ok(fired)
    }

    /// The earliest pending timer deadline in realm milliseconds, or `None`
    /// when no timer is pending (leg 66, D74): the shell's event loop arms
    /// its next wake from it instead of blocking on events alone.
    ///
    /// Deadlines at or below the current clock report as-is — a due-but-
    /// unfired timer (the clock passed its deadline between passes, or a
    /// pass that stopped at a throwing callback) maps to an immediate wake,
    /// so the loop self-corrects. Malformed entries are skipped rather than
    /// reported (the D56 scan posture — the store is host-written and
    /// page-tampering is a recorded refinement); a malformed store fails
    /// closed (the D56 class).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// assert_eq!(engine.next_timer_deadline().expect("the scan resolves"), None);
    /// engine
    ///     .evaluate("setTimeout(function () {}, 25); setTimeout(function () {}, 10);")
    ///     .expect("valid source");
    /// assert_eq!(engine.next_timer_deadline().expect("the scan resolves"), Some(10));
    /// ```
    pub fn next_timer_deadline(&mut self) -> Result<Option<u64>, ScriptError> {
        let context = &mut self.context;
        let store = timer_store(context).map_err(seam_error)?;
        let entries = entries_object(&store, context).map_err(seam_error)?;
        // No clock filter: a past deadline is exactly what the loop must
        // wake for (see the method docs).
        Ok(read_entries(&entries, context)
            .map_err(seam_error)?
            .into_iter()
            .map(|(deadline, _, _)| deadline)
            .min())
    }
}

/// Collects the entries whose deadline has arrived at `clock`, as
/// `(deadline, id, callback)` triples in deadline order (ties in
/// registration order — the HTML timer-task order).
fn collect_due_entries(
    entries: &JsObject,
    clock: u64,
    context: &mut Context,
) -> Result<Vec<(u64, u32, JsValue)>, JsError> {
    let mut due: Vec<(u64, u32, JsValue)> = read_entries(entries, context)?
        .into_iter()
        .filter(|(deadline, _, _)| *deadline <= clock)
        .collect();
    due.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    Ok(due)
}

/// Reads the store's entries as `(deadline, id, callback)` triples. Malformed
/// entries (a non-object value, an unreadable deadline, a non-numeric key)
/// are skipped rather than reported — the store is host-written and
/// page-tampering is a recorded refinement. Callers filter by deadline.
fn read_entries(
    entries: &JsObject,
    context: &mut Context,
) -> Result<Vec<(u64, u32, JsValue)>, JsError> {
    let mut read = Vec::new();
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
        let deadline = entry
            .get(JsString::from("due"), context)?
            .to_number(context)?;
        if !deadline.is_finite() || deadline < 0.0 {
            continue;
        }
        let callback = entry.get(JsString::from("callback"), context)?;
        read.push((deadline as u64, id, callback));
    }
    Ok(read)
}

/// Reads the entry's `args` property as the callback's argument list (leg 111,
/// D119). An absent/undefined `args` (the common no-extra-args case) or a
/// tampered non-array reads as no arguments — the fail-toward-inert posture of
/// the auxiliary entry fields (`repeat`/`interval`). The property read itself
/// is fail-closed (the D56 seam-error class).
fn read_entry_args(entry: Option<&JsObject>, context: &mut Context) -> JsResult<Vec<JsValue>> {
    let Some(entry) = entry else {
        return Ok(Vec::new());
    };
    let value = entry.get(JsString::from("args"), context)?;
    let Some(obj) = value.as_object() else {
        return Ok(Vec::new());
    };
    if !obj.is_array() {
        return Ok(Vec::new());
    }
    let array = JsArray::from_object(obj.clone())?;
    let length = array.length(context)?;
    let mut out = Vec::new();
    for index in 0..length {
        out.push(array.at(index as i64, context)?);
    }
    Ok(out)
}

/// The `setTimeout(callback, delay)` global (D56): schedules `callback` to
/// run when the virtual clock reaches `clock + delay`, and returns the timer
/// id. The callback must be callable **or a string source** (the browser
/// string form — leg 110/D118, probe-settled: the source rides the entry and
/// [`JsEngine::run_due_timers`] compiles it as a classic script at firing
/// time); the delay coerces by ToNumber and clamps negatives/NaN/infinities
/// to zero (the browser clamp). Any arguments beyond the delay ride the
/// callback (leg 111, D119 — the probe-measured browser shape:
/// `setTimeout(fn, 0, 'a', 'b')` delivers `'a', 'b'` to `fn`); the string form
/// ignores them (the source compiles as a classic script). Fail-closed: a
/// non-callable, non-string callback or a malformed store is a native
/// `TypeError` (the browser's silent acceptance of `42`/`null`/`undefined` at
/// enqueue is a recorded refinement).
fn set_timeout_shim(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    // The browser string form (leg 110, D118): a string handler is accepted
    // at enqueue — the source rides the entry and the firing path compiles
    // it as a classic script. Every other non-callable stays fail-closed
    // (the D56 gate — the browser's silent acceptance of `42`/`null`/
    // `undefined` is a recorded refinement).
    if !callback.is_string() && !callback.is_callable() {
        return Err(JsError::from_native(JsNativeError::typ().with_message(
            "setTimeout expects a callable callback or a string source",
        )));
    }
    let delay = args.get_or_undefined(1).to_number(context)?;
    let delay = if delay.is_finite() && delay > 0.0 {
        delay as u64
    } else {
        0
    };

    let store = timer_store(context)?;
    let next_id = read_next_id(&store, context)?;
    let clock = read_clock(&store, context)?;
    let due = clock.saturating_add(delay);

    // The extra arguments beyond the delay ride the entry (leg 111, D119 —
    // the probe-measured browser shape): the firing path passes them to the
    // callback. No extra arguments ride as an empty array.
    let extra_args = JsArray::from_iter(args.iter().skip(2).cloned(), context);

    let entry = ObjectInitializer::new(context)
        .property(JsString::from("callback"), callback, Attribute::all())
        .property(JsString::from("due"), due, Attribute::all())
        .property(JsString::from("args"), extra_args, Attribute::all())
        .build();
    let id = next_id;
    let incremented = id.checked_add(1).ok_or_else(|| {
        JsError::from_native(JsNativeError::typ().with_message("the timer id space is exhausted"))
    })?;
    let entries = entries_object(&store, context)?;
    entries.set(JsString::from(id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    Ok(JsValue::from(id))
}

/// The `setInterval(callback, delay)` global (leg 84, D92): schedules
/// `callback` to run when the virtual clock reaches `clock + delay` and
/// then re-fire every `delay` milliseconds — [`JsEngine::run_due_timers`]
/// re-arms the entry (deadline + interval) instead of consuming it. The
/// gates match [`set_timeout_shim`]: a callable callback **or a string
/// source** (the browser string form — leg 110/D118), the delay coerces by
/// ToNumber and clamps negatives/NaN/infinities to zero. A zero interval
/// re-fires every pass (the recorded busy-tab behaviour — no nested-timer
/// clamping, D74). Any arguments beyond the delay ride every firing (leg 111,
/// D119 — the entry carries them). Fail-closed: a non-callable, non-string
/// callback or a malformed store is a native `TypeError`.
fn set_interval_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    // The string form (leg 110, D118): the gate matches
    // [`set_timeout_shim`] — a string source rides the entry, every other
    // non-callable stays fail-closed (the D56 class).
    if !callback.is_string() && !callback.is_callable() {
        return Err(JsError::from_native(JsNativeError::typ().with_message(
            "setInterval expects a callable callback or a string source",
        )));
    }
    let delay = args.get_or_undefined(1).to_number(context)?;
    let delay = if delay.is_finite() && delay > 0.0 {
        delay as u64
    } else {
        0
    };

    let store = timer_store(context)?;
    let next_id = read_next_id(&store, context)?;
    let clock = read_clock(&store, context)?;
    let due = clock.saturating_add(delay);

    // The extra arguments beyond the delay ride the entry (leg 111, D119 —
    // the probe-measured browser shape): every firing passes them to the
    // callback. No extra arguments ride as an empty array.
    let extra_args = JsArray::from_iter(args.iter().skip(2).cloned(), context);

    let entry = ObjectInitializer::new(context)
        .property(JsString::from("callback"), callback, Attribute::all())
        .property(JsString::from("due"), due, Attribute::all())
        .property(JsString::from("args"), extra_args, Attribute::all())
        .property(JsString::from("repeat"), true, Attribute::all())
        .property(JsString::from("interval"), delay, Attribute::all())
        .build();
    let id = next_id;
    let incremented = id.checked_add(1).ok_or_else(|| {
        JsError::from_native(JsNativeError::typ().with_message("the timer id space is exhausted"))
    })?;
    let entries = entries_object(&store, context)?;
    entries.set(JsString::from(id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    Ok(JsValue::from(id))
}

/// The `queueMicrotask(callback)` global (leg 109, D117): enqueues
/// `callback` onto the realm's microtask queue — the same FIFO queue the
/// promise jobs ride (the probe-measured browser interleave shape: the two
/// job kinds drain in enqueue order). The callback runs at the next
/// microtask checkpoint with `this` = undefined (the probe-measured browser
/// shape — a sloppy callback coerces to the global object, a strict one
/// reads undefined) and no arguments. A throwing callback is absorbed and
/// the drain continues (the browser's report-and-continue shape; the realm
/// carries no error-report surface — the same divergence promise
/// rejections already carry). Fail-closed: a non-callable callback is a
/// native `TypeError` (the D56 callable-only posture — the browser string
/// form is a recorded refinement).
fn queue_microtask_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    if !callback.is_callable() {
        return Err(JsError::from_native(
            JsNativeError::typ().with_message("queueMicrotask expects a callable callback"),
        ));
    }
    // The job rides the promise-job FIFO (`Job::PromiseJob`) so the
    // callback interleaves with the promise reactions in enqueue order
    // (the probe-measured browser shape) — a separate generic-job queue
    // would batch apart from the promise jobs and diverge.
    let realm = context.realm().clone();
    context.enqueue_job(Job::PromiseJob(PromiseJob::with_realm(
        move |job_context: &mut Context| {
            let callable = callback.as_callable().ok_or_else(|| {
                JsError::from_native(
                    JsNativeError::typ()
                        .with_message("a queued microtask callback is no longer callable"),
                )
            })?;
            // The probe-measured browser shape: the callback rides
            // `this` = undefined and no arguments. A throw is absorbed —
            // the browser reports-and-continues the drain, and the realm
            // carries no error-report surface (the same divergence
            // promise rejections already carry).
            let _ = callable.call(&JsValue::undefined(), &[], job_context);
            Ok(JsValue::undefined())
        },
        realm,
    )));
    Ok(JsValue::undefined())
}

/// The `clearTimeout(id)`/`clearInterval(id)` global (D56): removes the
/// timer entry, if any — the two are interchangeable in the browser (one
/// id space, one entry store), so `clearInterval` rides this shim. An
/// unknown or non-numeric id is a no-op (the browser behaviour); the
/// return is always `undefined`.
fn clear_timeout_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = args.get_or_undefined(0).to_number(context)?;
    if id.is_finite() && id >= 0.0 {
        let store = timer_store(context)?;
        let entries = entries_object(&store, context)?;
        entries.delete_property_or_throw(JsString::from((id as u64).to_string()), context)?;
    }
    Ok(JsValue::undefined())
}

/// The hidden timer store off the realm's global object. Fail-closed: a
/// missing or non-object store is a native `TypeError` (the realm was built
/// by [`install`] — anything else is tampering or corruption).
fn timer_store(context: &mut Context) -> JsResult<JsObject> {
    let value = context
        .global_object()
        .get(JsString::from(STORE_PROPERTY), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            JsNativeError::typ().with_message("the timer store is missing from the realm"),
        )
    })
}

/// The store's `entries` table. Fail-closed like [`timer_store`].
fn entries_object(store: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = store.get(JsString::from("entries"), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            JsNativeError::typ().with_message("the timer entries table is malformed"),
        )
    })
}

/// The store's `nextId` counter as a [`u32`] (the id space — `PropertyKey`'s
/// numeric keys cap at `NonMaxU32`). Fail-closed on a malformed counter.
fn read_next_id(store: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = store
        .get(JsString::from("nextId"), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(JsError::from_native(
            JsNativeError::typ().with_message("the timer id counter is malformed"),
        ));
    }
    u32::try_from(value as u64).map_err(|_| {
        JsError::from_native(JsNativeError::typ().with_message("the timer id space is exhausted"))
    })
}

/// The store's `clock` as milliseconds. Fail-closed on a malformed clock.
fn read_clock(store: &JsObject, context: &mut Context) -> JsResult<u64> {
    let value = store
        .get(JsString::from("clock"), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(JsError::from_native(
            JsNativeError::typ().with_message("the timer clock is malformed"),
        ));
    }
    Ok(value as u64)
}

#[cfg(test)]
mod tests {
    use super::{JsEngine, ScriptError};
    use crate::engine::ScriptValue;

    #[test]
    fn should_flush_queued_promise_jobs_when_run_jobs_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var y = 0; Promise.resolve().then(function () { y = 1; });")
            .expect("valid source evaluates");
        assert_eq!(
            engine.evaluate("y").expect("valid source"),
            ScriptValue::Number(0.0),
            "the job is pending before run_jobs"
        );
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("y").expect("valid source"),
            ScriptValue::Number(1.0),
            "the flushed job ran"
        );
    }

    #[test]
    fn should_fire_a_scheduled_timer_when_the_clock_reaches_its_delay() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(function () { fired = 7; }, 100);")
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("no timers due at clock 0"),
            0,
            "nothing fires before the delay elapses"
        );
        assert_eq!(
            engine.evaluate("typeof fired").expect("valid source"),
            ScriptValue::String("undefined".to_owned()),
            "the callback has not run"
        );
        engine.set_clock(100).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the due timer fires"
        );
        assert_eq!(
            engine.evaluate("fired").expect("valid source"),
            ScriptValue::Number(7.0),
            "the callback ran"
        );
    }

    #[test]
    fn should_return_a_numeric_timer_id_when_set_timeout_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("typeof setTimeout(function () {}, 1)")
                .expect("valid source evaluates"),
            ScriptValue::String("number".to_owned()),
            "the timer id is a number"
        );
    }

    #[test]
    fn should_start_timer_ids_at_one_and_keep_them_monotonic_when_timers_are_scheduled_in_sequence()
    {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = setTimeout(function () {}, 1); \
                     var b = setTimeout(function () {}, 1); \
                     var c = setTimeout(function () {}, 1); \
                     a + ',' + b + ',' + c"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,2,3".to_owned()),
            "ids start at 1 and increase"
        );
    }

    #[test]
    fn should_fire_timers_in_deadline_order_when_delays_differ() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 setTimeout(function () { order.push('a'); }, 200); \
                 setTimeout(function () { order.push('b'); }, 50);",
            )
            .expect("valid source evaluates");
        engine.set_clock(200).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("both timers are due"),
            2,
            "both due timers fire"
        );
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("b,a".to_owned()),
            "the shorter delay fires first (deadline order, not registration order)"
        );
    }

    #[test]
    fn should_cancel_a_timer_when_clear_timeout_removes_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var tid = setTimeout(function () { fired = 1; }, 10);")
            .expect("valid source evaluates");
        engine
            .evaluate("clearTimeout(tid);")
            .expect("valid source evaluates");
        engine.set_clock(100).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("nothing is due"),
            0,
            "the cancelled timer never fires"
        );
        assert_eq!(
            engine.evaluate("typeof fired").expect("valid source"),
            ScriptValue::String("undefined".to_owned()),
            "the cancelled callback never ran"
        );
    }

    #[test]
    fn should_ignore_clear_timeout_when_the_id_is_unknown() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("clearTimeout(999);")
                .expect("an unknown id is a no-op"),
            ScriptValue::Undefined,
            "clearTimeout returns undefined"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_callback_is_not_callable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("setTimeout(42, 10);")
            .expect_err("a non-callable callback fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_stop_firing_and_report_the_error_when_a_timer_callback_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "setTimeout(function () { throw new Error('boom'); }, 1); \
                 setTimeout(function () { fired = 1; }, 1);",
            )
            .expect("valid source evaluates");
        engine.set_clock(1).expect("the clock advances");
        let error = engine
            .run_due_timers()
            .expect_err("a throwing callback fails the pass closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert_eq!(
            engine
                .run_due_timers()
                .expect("the remaining timer still fires"),
            1,
            "the pass stops at the throw; the next pass fires what remains"
        );
        assert_eq!(
            engine.evaluate("fired").expect("valid source"),
            ScriptValue::Number(1.0),
            "the surviving callback ran"
        );
    }

    #[test]
    fn should_flush_jobs_between_timer_callbacks_when_a_callback_enqueues_a_job() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var seq = []; \
                 setTimeout(function () { seq.push('t1'); \
                     Promise.resolve().then(function () { seq.push('job'); }); }, 0); \
                 setTimeout(function () { seq.push('t2'); }, 0);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("both timers are due"),
            2,
            "both timers fire"
        );
        assert_eq!(
            engine.evaluate("seq.join(',')").expect("valid source"),
            ScriptValue::String("t1,job,t2".to_owned()),
            "the first callback's job runs before the second callback (the event-loop order)"
        );
    }

    #[test]
    fn should_not_fire_a_timer_scheduled_during_the_run_in_the_same_pass() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var inner = 0; \
                 setTimeout(function () { setTimeout(function () { inner = 1; }, 0); }, 0);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the outer timer fires"),
            1,
            "only the outer timer fires (the due set is snapshotted before firing)"
        );
        assert_eq!(
            engine.evaluate("inner").expect("valid source"),
            ScriptValue::Number(0.0),
            "the nested timer waits for the next pass"
        );
        assert_eq!(
            engine.run_due_timers().expect("the nested timer fires"),
            1,
            "the next pass fires it"
        );
        assert_eq!(
            engine.evaluate("inner").expect("valid source"),
            ScriptValue::Number(1.0),
            "the nested callback ran"
        );
    }

    #[test]
    fn should_reject_constructing_a_timer_with_new_when_set_timeout_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new setTimeout();")
            .expect_err("the global is not a constructor");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_clamp_a_negative_delay_to_zero_when_set_timeout_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(function () { fired = 1; }, -500);")
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the clamped timer is due"),
            1,
            "a negative delay clamps to zero and fires immediately"
        );
    }

    // --- The next-deadline scan (leg 66, D74) ----------------------------------
    //
    // The windowed event loop arms its next wake from the earliest
    // pending deadline: the scan reports it (past deadlines included —
    // a due-but-unfired timer must wake the loop immediately), and the
    // malformed-entry skip posture matches the firing scan.

    #[test]
    fn should_report_no_deadline_when_no_timer_is_pending() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            None,
            "a fresh realm has no pending timer"
        );
        engine
            .evaluate("setTimeout(function () {}, 10);")
            .expect("valid source evaluates");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(10),
            "the scheduled deadline reports"
        );
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the timer fires"),
            1,
            "the due timer fires"
        );
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            None,
            "the fired timer no longer reports"
        );
    }

    #[test]
    fn should_report_the_earliest_deadline_when_several_timers_are_pending() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "setTimeout(function () {}, 100); \
                 setTimeout(function () {}, 50); \
                 setTimeout(function () {}, 200);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(50),
            "the earliest pending deadline reports"
        );
    }

    #[test]
    fn should_report_a_past_deadline_when_a_timer_is_due_but_not_yet_fired() {
        // The wake self-correction: a due-but-unfired timer (the clock
        // passed its deadline between passes) reports a past deadline —
        // the loop's wake maps to an immediate iteration.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(function () {}, 50);")
            .expect("valid source evaluates");
        engine.set_clock(100).expect("the clock advances");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(50),
            "the past deadline still reports (the loop wakes immediately)"
        );
    }

    #[test]
    fn should_skip_a_malformed_entry_when_reading_the_next_deadline() {
        // The D56 skip posture: a tampered entry (a non-object value)
        // is skipped rather than reported — the valid entry still
        // carries the scan.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "setTimeout(function () {}, 50); \
                 __rowser_script_timer_store.entries[7] = 42;",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(50),
            "the malformed entry is skipped; the valid deadline reports"
        );
    }

    // --- The repeating timers (leg 84, D92) -----------------------------------
    //
    // `setInterval` schedules a callback that re-fires every interval; the
    // entry re-arms (deadline + interval) instead of being consumed, so the
    // D74 tick drives the repetition with no shell change. `clearInterval`
    // shares the `clearTimeout` deletion (one id space, interchangeable).

    #[test]
    fn should_fire_an_interval_timer_repeatedly_when_the_clock_advances_past_each_interval() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var count = 0; setInterval(function () { count += 1; }, 10);")
            .expect("valid source evaluates");
        // Nothing fires before the first interval elapses.
        assert_eq!(
            engine.run_due_timers().expect("no firing before the delay"),
            0
        );
        // Each clock step past the interval re-fires the callback (the
        // deadline re-arms at deadline + interval).
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the first firing"),
            1,
            "the interval fires at its first deadline"
        );
        assert_eq!(
            engine.evaluate("count").expect("valid source"),
            ScriptValue::Number(1.0)
        );
        engine.set_clock(20).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the second firing"),
            1,
            "the re-armed interval fires at the next deadline"
        );
        engine.set_clock(30).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the third firing"),
            1,
            "and again at the one after"
        );
        assert_eq!(
            engine.evaluate("count").expect("valid source"),
            ScriptValue::Number(3.0),
            "the callback ran once per elapsed interval"
        );
    }

    #[test]
    fn should_return_a_numeric_timer_id_when_set_interval_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("var tid = setInterval(function () {}, 1); typeof tid")
                .expect("valid source evaluates"),
            ScriptValue::String("number".to_owned()),
            "the timer id is a number"
        );
    }

    #[test]
    fn should_stop_an_interval_when_clear_interval_removes_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var count = 0; var tid = setInterval(function () { count += 1; }, 10);")
            .expect("valid source evaluates");
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the first firing"),
            1,
            "the interval fires once"
        );
        engine
            .evaluate("clearInterval(tid);")
            .expect("valid source evaluates");
        engine.set_clock(20).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("nothing is due"),
            0,
            "the cleared interval never fires again"
        );
        assert_eq!(
            engine.evaluate("count").expect("valid source"),
            ScriptValue::Number(1.0),
            "the callback ran only before the clear"
        );
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            None,
            "the cleared interval reports no pending deadline"
        );
    }

    #[test]
    fn should_share_the_timer_id_space_when_set_interval_and_set_timeout_are_scheduled_in_sequence()
    {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = setTimeout(function () {}, 1); \
                     var b = setInterval(function () {}, 1); \
                     var c = setTimeout(function () {}, 1); \
                     a + ',' + b + ',' + c"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,2,3".to_owned()),
            "ids start at 1 and increase across both timer kinds (one id space)"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_interval_callback_is_not_callable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("setInterval(42, 10);")
            .expect_err("a non-callable callback fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_report_the_rescheduled_deadline_when_an_interval_is_pending() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setInterval(function () {}, 10);")
            .expect("valid source evaluates");
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(10),
            "the first deadline reports"
        );
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the firing"),
            1,
            "the interval fires"
        );
        assert_eq!(
            engine.next_timer_deadline().expect("the scan resolves"),
            Some(20),
            "the re-armed deadline reports (the loop wakes for the next interval)"
        );
    }

    // --- The microtask queue global (leg 109, D117) ----------------------------
    //
    // `queueMicrotask(callback)` enqueues the callback onto the realm's
    // microtask queue — the same FIFO queue the promise jobs ride (the
    // probe-measured browser interleave shape). The checkpoint drains it
    // (the D56/D73/D115 postures); no new drain point rides.

    #[test]
    fn should_run_a_queued_microtask_at_the_job_checkpoint() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var ran = 0; queueMicrotask(function () { ran = 1; });")
            .expect("valid source evaluates");
        assert_eq!(
            engine.evaluate("ran").expect("valid source"),
            ScriptValue::Number(0.0),
            "the callback is pending before the checkpoint"
        );
        engine.run_jobs().expect("the checkpoint drains");
        assert_eq!(
            engine.evaluate("ran").expect("valid source"),
            ScriptValue::Number(1.0),
            "the queued callback ran at the checkpoint"
        );
    }

    #[test]
    fn should_interleave_queue_microtask_and_promise_jobs_in_fifo_order() {
        // The probe-measured browser shape (the B shape): one FIFO queue —
        // `queueMicrotask` and promise jobs interleave in enqueue order.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 queueMicrotask(function () { order.push('q1'); }); \
                 Promise.resolve().then(function () { order.push('p1'); }); \
                 queueMicrotask(function () { order.push('q2'); }); \
                 Promise.resolve().then(function () { order.push('p2'); });",
            )
            .expect("valid source evaluates");
        engine.run_jobs().expect("the checkpoint drains");
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("q1,p1,q2,p2".to_owned()),
            "the two job kinds interleave in FIFO enqueue order (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_run_a_microtask_queued_inside_a_timer_callback_before_the_next_timer() {
        // The probe-measured browser shape (the C shape): the checkpoint
        // drains between timer callbacks (the D56 event-loop order).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 setTimeout(function () { \
                     queueMicrotask(function () { order.push('qm'); }); \
                     order.push('t1'); \
                 }, 0); \
                 setTimeout(function () { order.push('t2'); }, 0);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("both timers are due"),
            2,
            "both timers fire"
        );
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("t1,qm,t2".to_owned()),
            "the microtask queued inside the first callback drains before the second timer (the probe-measured C shape)"
        );
    }

    #[test]
    fn should_drain_a_reentrantly_queued_microtask_in_the_same_checkpoint() {
        // The probe-measured browser shape (the D shape): the queue
        // drains to exhaustion — a job queued during the drain runs in
        // the same pass.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 queueMicrotask(function () { \
                     order.push('outer'); \
                     queueMicrotask(function () { order.push('inner'); }); \
                 });",
            )
            .expect("valid source evaluates");
        engine.run_jobs().expect("the checkpoint drains");
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("outer,inner".to_owned()),
            "the reentrantly queued job runs in the same drain (the queue empties)"
        );
    }

    #[test]
    fn should_invoke_the_queued_callback_with_undefined_this() {
        // The probe-measured browser shape (the E shape): the callback
        // rides `this` = undefined — a strict callback reads undefined,
        // a sloppy one coerces to the global object.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var strict_this; var sloppy_this; \
                 queueMicrotask(function () { 'use strict'; strict_this = String(this); }); \
                 queueMicrotask(function () { sloppy_this = (this === globalThis); });",
            )
            .expect("valid source evaluates");
        engine.run_jobs().expect("the checkpoint drains");
        assert_eq!(
            engine.evaluate("strict_this").expect("valid source"),
            ScriptValue::String("undefined".to_owned()),
            "the strict callback reads undefined (the probe-measured browser shape)"
        );
        assert_eq!(
            engine.evaluate("sloppy_this").expect("valid source"),
            ScriptValue::Boolean(true),
            "the sloppy callback coerces to the global object"
        );
    }

    #[test]
    fn should_continue_the_drain_when_a_queued_microtask_throws() {
        // The probe-measured browser shape: a throwing microtask is
        // reported and the queue continues (the realm carries no
        // error-report surface — the same divergence promise rejections
        // already carry).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var after = 0; \
                 queueMicrotask(function () { throw new Error('boom'); }); \
                 queueMicrotask(function () { after = 1; });",
            )
            .expect("valid source evaluates");
        engine
            .run_jobs()
            .expect("the drain continues past the throwing job");
        assert_eq!(
            engine.evaluate("after").expect("valid source"),
            ScriptValue::Number(1.0),
            "the job after the throwing one still runs"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_microtask_callback_is_not_callable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "queueMicrotask(42);",
            "queueMicrotask('code');",
            "queueMicrotask();",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("a non-callable callback fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source}: expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_reject_constructing_queue_microtask_with_new() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new queueMicrotask(function () {});")
            .expect_err("the global is not a constructor");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_report_the_surface_shape_and_return_undefined() {
        // The probe-measured browser shapes (the A + H shapes).
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("typeof queueMicrotask + ':' + queueMicrotask.length")
                .expect("valid source evaluates"),
            ScriptValue::String("function:1".to_owned()),
            "the global is a length-1 function (the probe-measured browser shape)"
        );
        assert_eq!(
            engine
                .evaluate("queueMicrotask(function () {})")
                .expect("valid source evaluates"),
            ScriptValue::Undefined,
            "the call returns undefined (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_interleave_interval_and_timeout_firings_in_deadline_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 setInterval(function () { order.push('i'); }, 20); \
                 setTimeout(function () { order.push('t'); }, 10);",
            )
            .expect("valid source evaluates");
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the timeout is due"),
            1,
            "the shorter-deadline timeout fires first"
        );
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("t".to_owned())
        );
        engine.set_clock(20).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the interval is due"),
            1,
            "the interval fires at its deadline"
        );
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("t,i".to_owned()),
            "the timeout ran before the interval (deadline order)"
        );
    }

    // --- The string-form timer callbacks (leg 110, D118) ------------------------
    //
    // The probe-measured browser shape (two headless chromium CLI cycles):
    // a string handler is accepted at enqueue and the source rides the
    // entry; the firing path compiles it as a **classic script** (a
    // top-level `var` creates a global, a top-level `return` is a
    // SyntaxError, `this` is the global object). A throwing or
    // non-compiling source fails the pass closed (browsers
    // report-and-continue — the D56 posture, recorded). The enqueue gate
    // stays fail-closed for every other non-callable (the browser's silent
    // acceptance of `42`/`null`/`undefined` at enqueue is a recorded
    // refinement — the realm keeps the D56 TypeError class).

    #[test]
    fn should_fire_a_string_form_set_timeout_when_the_clock_reaches_its_delay() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(\"fired = 1;\", 10);")
            .expect("the string-form enqueue accepts the source");
        assert_eq!(
            engine.run_due_timers().expect("nothing due yet"),
            0,
            "the timer is not due before its delay"
        );
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine
                .run_due_timers()
                .expect("the string-form timer fires"),
            1,
            "the string-form timer fires at its deadline"
        );
        assert_eq!(
            engine.evaluate("fired").expect("valid source"),
            ScriptValue::Number(1.0),
            "the source ran (the global write is visible)"
        );
    }

    #[test]
    fn should_evaluate_a_string_form_source_in_the_global_scope_when_it_fires() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(\"var probeVar = 7;\", 0);")
            .expect("the string-form enqueue accepts the source");
        assert_eq!(
            engine
                .run_due_timers()
                .expect("the string-form timer fires"),
            1
        );
        assert_eq!(
            engine.evaluate("probeVar").expect("valid source"),
            ScriptValue::Number(7.0),
            "a top-level `var` in the source creates a global (the probe-measured classic-script shape — a function-body compile would keep it local)"
        );
    }

    #[test]
    fn should_invoke_the_string_form_with_the_global_object_as_this_when_it_fires() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "setTimeout(\"window.__probeThis = (this === window) ? 'window' : 'other';\", 0);",
            )
            .expect("the string-form enqueue accepts the source");
        assert_eq!(
            engine
                .run_due_timers()
                .expect("the string-form timer fires"),
            1
        );
        assert_eq!(
            engine.evaluate("window.__probeThis").expect("valid source"),
            ScriptValue::String("window".to_owned()),
            "the source's `this` is the global object (the probe-measured shape — `this === window`)"
        );
    }

    #[test]
    fn should_fire_a_string_form_set_interval_repeatedly_when_the_clock_advances_past_each_interval()
     {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var count = 0; setInterval(\"count = count + 1;\", 10);")
            .expect("the string-form enqueue accepts the source");
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the interval is due"),
            1,
            "the first firing"
        );
        engine.set_clock(20).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the interval is due again"),
            1,
            "the re-armed interval fires again"
        );
        assert_eq!(
            engine.evaluate("count").expect("valid source"),
            ScriptValue::Number(2.0),
            "the string source ran on every pass"
        );
    }

    #[test]
    fn should_fail_closed_with_a_syntax_error_when_the_string_form_source_does_not_compile() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.evaluate("setTimeout(\"return 42;\", 0);").expect(
            "the enqueue accepts the source (the browser accepted it — the probe C-enqueue shape)",
        );
        let error = engine
            .run_due_timers()
            .expect_err("the non-compiling source fails the pass closed");
        assert!(
            matches!(error, ScriptError::Syntax(_)),
            "expected a syntax error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_string_form_callback_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "setTimeout(\"throw new Error('boom');\", 0); \
                 setTimeout(\"fired = 1;\", 0);",
            )
            .expect("valid source evaluates");
        let error = engine
            .run_due_timers()
            .expect_err("the throwing source fails the pass closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert_eq!(
            engine
                .run_due_timers()
                .expect("the remaining timer still fires"),
            1,
            "the pass stops at the throw; the next pass fires what remains"
        );
        assert_eq!(
            engine.evaluate("fired").expect("valid source"),
            ScriptValue::Number(1.0),
            "the surviving timer ran"
        );
    }

    #[test]
    fn should_clear_a_string_form_timer_when_clear_timeout_removes_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var fired; var probeId = setTimeout(\"fired = 1;\", 0); clearTimeout(probeId);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("nothing pending"),
            0,
            "the cleared string-form timer does not fire"
        );
        assert!(
            matches!(
                engine.evaluate("fired").expect("valid source"),
                ScriptValue::Undefined
            ),
            "the cleared source never ran"
        );
    }

    // --- The extra-argument plumbing (leg 111, D119) ---------------------------
    //
    // The probe-measured browser shape (one headless chromium CLI cycle):
    // extra arguments beyond the delay ride the callback (values, order,
    // count, object identity by reference, an explicit undefined); `setInterval`
    // rides them on every firing; the string form accepts them at enqueue and
    // ignores them (the source compiles as a classic script — no argument
    // surface); `this` stays the global object. The realm's enqueue carries
    // `args[2..]` onto the entry and the firing path passes them to the
    // callable. A tampered non-array `args` reads as no arguments (the
    // fail-toward-inert posture of the auxiliary entry fields).

    #[test]
    fn should_pass_extra_arguments_to_the_timer_callback_when_set_timeout_is_called_with_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var got = ''; \
                 setTimeout(function () { \
                     got = arguments.length + ':' + String(arguments[0]) + ',' + String(arguments[1]); \
                 }, 0, 'a', 'b');",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("got").expect("valid source"),
            ScriptValue::String("2:a,b".to_owned()),
            "the extra arguments ride the callback (count, values, order — the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_pass_no_arguments_to_the_timer_callback_when_set_timeout_is_called_without_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var n = -1; setTimeout(function () { n = arguments.length; }, 0);")
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("n").expect("valid source"),
            ScriptValue::Number(0.0),
            "a timer without extra arguments delivers zero arguments"
        );
    }

    #[test]
    fn should_pass_an_explicit_undefined_argument_when_set_timeout_is_called_with_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var got = ''; \
                 setTimeout(function () { \
                     got = arguments.length + ':' + String(arguments[0]); \
                 }, 0, undefined);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("got").expect("valid source"),
            ScriptValue::String("1:undefined".to_owned()),
            "an explicit undefined rides as an argument (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_pass_object_arguments_by_reference_when_set_timeout_is_called_with_an_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var dObj = { v: 1 }; var same = false; \
                 setTimeout(function () { same = (arguments[0] === dObj); }, 0, dObj);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("same").expect("valid source"),
            ScriptValue::Boolean(true),
            "the object argument rides by reference (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_pass_mixed_type_arguments_unchanged_when_set_timeout_is_called_with_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var got = ''; \
                 setTimeout(function () { \
                     got = arguments.length + ':' + String(arguments[0]) + ',' + String(arguments[1]) \
                         + ',' + String(arguments[2]) + ',' + String(arguments[3]); \
                 }, 0, 42, 's', null, true);",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("got").expect("valid source"),
            ScriptValue::String("4:42,s,null,true".to_owned()),
            "the mixed-type arguments ride unchanged (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_pass_extra_arguments_on_every_firing_when_set_interval_is_called_with_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var count = 0; var last = ''; \
                 setInterval(function () { \
                     count += 1; \
                     last = arguments.length + ':' + String(arguments[0]) + ',' + String(arguments[1]); \
                 }, 10, 'x', 'y');",
            )
            .expect("valid source evaluates");
        engine.set_clock(10).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the first firing"),
            1,
            "the interval fires at its first deadline"
        );
        assert_eq!(
            engine.evaluate("last").expect("valid source"),
            ScriptValue::String("2:x,y".to_owned()),
            "the extra arguments ride the first firing"
        );
        engine.set_clock(20).expect("the clock advances");
        assert_eq!(
            engine.run_due_timers().expect("the second firing"),
            1,
            "the re-armed interval fires again"
        );
        assert_eq!(
            engine.evaluate("count").expect("valid source"),
            ScriptValue::Number(2.0),
            "the callback ran twice"
        );
        assert_eq!(
            engine.evaluate("last").expect("valid source"),
            ScriptValue::String("2:x,y".to_owned()),
            "the extra arguments ride every firing (the entry carries them)"
        );
    }

    #[test]
    fn should_ignore_extra_arguments_when_the_handler_is_a_string_source() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("setTimeout(\"window.__g = 'ran';\", 0, 'ignored', 'args');")
            .expect("the enqueue accepts the source with extra arguments");
        assert_eq!(
            engine.run_due_timers().expect("the timer fires"),
            1,
            "the string-form timer fires despite the extra arguments"
        );
        assert_eq!(
            engine.evaluate("window.__g").expect("valid source"),
            ScriptValue::String("ran".to_owned()),
            "the source ran — the extra arguments are ignored (the probe-measured browser shape: the source compiles as a classic script, no argument surface)"
        );
    }

    #[test]
    fn should_keep_the_global_object_as_this_when_extra_arguments_ride_the_callback() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var isGlobal = false; \
                 setTimeout(function () { isGlobal = (this === globalThis); }, 0, 'x');",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires"
        );
        assert_eq!(
            engine.evaluate("isGlobal").expect("valid source"),
            ScriptValue::Boolean(true),
            "the callback's `this` is still the global object (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_pass_no_arguments_when_the_entry_args_is_tampered_to_a_non_array() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var n = -1; \
                 setTimeout(function () { n = arguments.length; }, 0); \
                 __rowser_script_timer_store.entries[1].args = { length: 2, 0: 'x', 1: 'y' };",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine.run_due_timers().expect("the timer is due"),
            1,
            "the timer fires despite the tampered args"
        );
        assert_eq!(
            engine.evaluate("n").expect("valid source"),
            ScriptValue::Number(0.0),
            "the tampered array-like (non-Array) args read as no arguments — the realm requires a real JsArray, no duck-typing (the fail-toward-inert posture of the auxiliary entry fields)"
        );
    }
}
