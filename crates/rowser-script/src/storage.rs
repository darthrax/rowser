//! The Web Storage surface: the realm-side `localStorage`/`sessionStorage`
//! globals over the D77 store's data shape (docs/decisions.md D79, leg 71).
//!
//! The binding answers the five questions D77 recorded for the storage
//! consumer chain:
//!
//! - **The synchronous read shape** — the realm carries an in-memory
//!   mirror (the entries array in each storage's hidden state); `getItem`
//!   and friends read it synchronously, and every mutation enqueues a
//!   typed write onto a hidden queue. The host drains the queue with
//!   [`JsEngine::take_storage_writes`] — a **take** (the queues empty):
//!   writes carry no callback and the drain is atomic within one tick,
//!   so the D75/D76 snapshot+settle-by-id machinery has nothing to settle
//!   against.
//! - **The hydration preload** — [`JsEngine::bind_storage`] installs the
//!   globals with the origin's entries already injected: the windowed app
//!   reads them from the `rowser-storage` store (localStorage) and its
//!   per-run session map (sessionStorage) and hands them over.
//! - **The write drain** — the app takes the queue at the page-load
//!   checkpoint, every event-loop tick (after the fetch drain), before a
//!   realm replacement (the outgoing realm's writes), and at exit flush.
//! - **The sessionStorage lifetime** — per-run, owned by the app and
//!   re-injected into every fresh realm: the session map survives
//!   same-tab navigations (the browser shape) and never rides the disk.
//! - **The origin production** — the app produces the origin (`Url::origin`,
//!   http/https only) and binds it; the realm never guesses one. A page
//!   without an origin (file/default) carries no storage globals at all
//!   (`typeof localStorage === 'undefined'` — the recorded posture).
//!
//! The shape follows the D56/D58/D76 hidden-store discipline: the globals
//! are installed at bind time, each carries its state under a hidden
//! property, the method shims are safe function pointers (the workspace
//! denies `unsafe_code`) that re-read the state through a receiver gate —
//! a borrowed or malformed receiver is a `TypeError`. The entries ride a
//! `JsArray` of `{key, value}` pairs (the insertion order is the store's
//! rowid contract: an overwrite keeps position, a remove + re-set moves
//! to the end). Fail-closed throughout: nothing panics, and no
//! vendored-engine type crosses this crate's API.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue,
    object::{ObjectInitializer, builtins::JsArray},
    property::Attribute,
};

use crate::dom::{native_function, require_string, type_error};
use crate::engine::{JsEngine, ScriptError, classify};

/// Maps a vendored-engine failure onto the seam taxonomy (the D56/D73
/// call-site posture — every binding owns every error it maps).
fn seam_error(error: JsError) -> ScriptError {
    classify(&error)
}

/// The hidden global property carrying the storage store (the `local` and
/// `session` storage objects). Present only while the realm is bound —
/// page script could inspect or tamper with it: the recorded D56 class.
const STORE_PROPERTY: &str = "__rowser_script_storage_store";

/// The hidden property on each storage object carrying its state
/// (`kind`/`entries`/`queue`).
const STATE_PROPERTY: &str = "__rowser_script_storage_state";

/// The state `kind` values (the discriminator every reader checks — and
/// the store's property names, which share the shape).
const KIND_LOCAL: &str = "local";
const KIND_SESSION: &str = "session";

/// Which storage a queued write targets (D79): `localStorage` writes ride
/// the persisted store; `sessionStorage` writes ride the app's per-run
/// session map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageWriteKind {
    /// A `localStorage` write — persisted through the `rowser-storage`
    /// store under the bound origin.
    Local,
    /// A `sessionStorage` write — the app's per-run session map (never
    /// persisted; it survives same-tab navigations).
    Session,
}

/// One queued storage mutation (D79): the typed write the realm's shims
/// enqueue and the host drain applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageWriteOp {
    /// `setItem(key, value)` — the key's value replaces any previous one
    /// (the overwrite keeps the key's insertion position).
    Set {
        /// The key the write targets.
        key: String,
        /// The value the key takes.
        value: String,
    },
    /// `removeItem(key)` — the key leaves the origin (idempotent: removing
    /// a key that was never set succeeds, the browser shape).
    Remove {
        /// The key the write removes.
        key: String,
    },
    /// `clear()` — every entry of the storage leaves.
    Clear,
}

/// One queued storage write in registration order (D79): the kind names
/// the storage, the op names the mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageWrite {
    /// Which storage the write targets.
    pub kind: StorageWriteKind,
    /// The mutation the page asked for.
    pub op: StorageWriteOp,
}

impl JsEngine {
    /// Binds the realm's Web Storage surface (D79): installs the
    /// `localStorage`/`sessionStorage` globals over `origin`, with the
    /// given entries preloaded into each mirror (the hydration preload —
    /// the windowed app reads them from the `rowser-storage` store and
    /// its per-run session map).
    ///
    /// One bind per engine (the page-load lifecycle — a navigation builds
    /// a fresh realm): a second bind, or an empty origin, fails closed as
    /// a [`ScriptError::Engine`]. An engine that was never bound carries
    /// no storage globals at all (the file/default-page posture —
    /// `typeof localStorage === 'undefined'`).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .bind_storage(
    ///         "https://example.test",
    ///         &[("token".to_owned(), "abc".to_owned())],
    ///         &[],
    ///     )
    ///     .expect("the storage binds");
    /// assert_eq!(
    ///     engine
    ///         .evaluate("localStorage.getItem('token')")
    ///         .expect("valid source"),
    ///     ScriptValue::String("abc".to_owned()),
    /// );
    /// ```
    pub fn bind_storage(
        &mut self,
        origin: &str,
        local_entries: &[(String, String)],
        session_entries: &[(String, String)],
    ) -> Result<(), ScriptError> {
        if origin.is_empty() {
            return Err(ScriptError::Engine(
                "the storage origin is empty".to_owned(),
            ));
        }
        let context = &mut self.context;
        let global = context.global_object();
        if global
            .get(JsString::from(STORE_PROPERTY), context)
            .map_err(seam_error)?
            .as_object()
            .is_some()
        {
            return Err(ScriptError::Engine(
                "storage is already bound to this realm".to_owned(),
            ));
        }
        let local = build_storage(context, KIND_LOCAL, local_entries).map_err(seam_error)?;
        let session = build_storage(context, KIND_SESSION, session_entries).map_err(seam_error)?;
        let store = ObjectInitializer::new(context)
            .property(JsString::from(KIND_LOCAL), local.clone(), Attribute::all())
            .property(
                JsString::from(KIND_SESSION),
                session.clone(),
                Attribute::all(),
            )
            .build();
        global
            .set(JsString::from(STORE_PROPERTY), store, true, context)
            .map_err(seam_error)?;
        for (name, storage) in [("localStorage", local), ("sessionStorage", session)] {
            global
                .set(JsString::from(name), storage, true, context)
                .map_err(seam_error)?;
        }
        Ok(())
    }

    /// The queued storage writes in registration order (D79) — the host
    /// drain's snapshot. The read is a **take**: both queues empty after
    /// the call (the writes carry no callback, and the drain is atomic
    /// within one tick — the D75/D76 snapshot+settle machinery has
    /// nothing to settle against here). An unbound realm reports no
    /// writes (the tick drains every page); a malformed queue entry is
    /// skipped rather than reported — the D56 skip posture (the queues
    /// are host-shaped; page tampering is the recorded D56 class).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, StorageWriteKind, StorageWriteOp};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine.bind_storage("https://example.test", &[], &[]).expect("binds");
    /// engine
    ///     .evaluate("localStorage.setItem('a', '1');")
    ///     .expect("valid source");
    /// let writes = engine.take_storage_writes().expect("the drain resolves");
    /// assert_eq!(writes[0].kind, StorageWriteKind::Local);
    /// assert_eq!(
    ///     writes[0].op,
    ///     StorageWriteOp::Set { key: "a".to_owned(), value: "1".to_owned() }
    /// );
    /// ```
    pub fn take_storage_writes(&mut self) -> Result<Vec<StorageWrite>, ScriptError> {
        let context = &mut self.context;
        let Some(store) = context
            .global_object()
            .get(JsString::from(STORE_PROPERTY), context)
            .map_err(|error| ScriptError::Engine(error.to_string()))?
            .as_object()
        else {
            // Unbound: the tick drains every page — a graceful no-op.
            return Ok(Vec::new());
        };
        let mut writes = Vec::new();
        for (name, kind) in [
            (KIND_LOCAL, StorageWriteKind::Local),
            (KIND_SESSION, StorageWriteKind::Session),
        ] {
            let Some(storage) = store
                .get(JsString::from(name), context)
                .map_err(seam_error)?
                .as_object()
            else {
                continue;
            };
            let (state, _) =
                storage_state_of(&storage, "the storage drain", context).map_err(seam_error)?;
            let queue = state_array(&state, "queue", context).map_err(seam_error)?;
            let length = queue.length(context).map_err(seam_error)?;
            for index in 0..length {
                let value = queue.at(index as i64, context).map_err(seam_error)?;
                if let Some(op) = read_write_op(&value, context).map_err(seam_error)? {
                    writes.push(StorageWrite { kind, op });
                }
            }
            // Empty the queue (the array replacement — the hydration
            // `clear_children` precedent: arrays have no in-place clear
            // in the safe API).
            let empty = JsArray::new(context).map_err(seam_error)?;
            state
                .set(
                    JsString::from("queue"),
                    JsObject::from(empty),
                    true,
                    context,
                )
                .map_err(seam_error)?;
        }
        Ok(writes)
    }
}

/// Builds one storage object: the hidden state (kind + entries mirror +
/// write queue) with `entries` preloaded, the method surface, and the
/// live `length` accessor.
fn build_storage(
    context: &mut Context,
    kind: &'static str,
    entries: &[(String, String)],
) -> JsResult<JsObject> {
    let entries_array = JsArray::new(context)?;
    for (key, value) in entries {
        entries_array.push(
            build_pair(
                context,
                JsString::from(key.as_str()),
                JsString::from(value.as_str()),
            )?,
            context,
        )?;
    }
    let queue = JsArray::new(context)?;
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from("kind"),
            JsValue::from(JsString::from(kind)),
            Attribute::all(),
        )
        .property(
            JsString::from("entries"),
            JsObject::from(entries_array),
            Attribute::all(),
        )
        .property(
            JsString::from("queue"),
            JsObject::from(queue),
            Attribute::all(),
        )
        .build();
    let get_item = native_function(context, "getItem", storage_get_item_shim);
    let set_item = native_function(context, "setItem", storage_set_item_shim);
    let remove_item = native_function(context, "removeItem", storage_remove_item_shim);
    let clear = native_function(context, "clear", storage_clear_shim);
    let key = native_function(context, "key", storage_key_shim);
    let length_get = native_function(context, "length", storage_length_get_shim);
    let storage = ObjectInitializer::new(context)
        .property(JsString::from(STATE_PROPERTY), state, Attribute::all())
        .property(JsString::from("getItem"), get_item, Attribute::all())
        .property(JsString::from("setItem"), set_item, Attribute::all())
        .property(JsString::from("removeItem"), remove_item, Attribute::all())
        .property(JsString::from("clear"), clear, Attribute::all())
        .property(JsString::from("key"), key, Attribute::all())
        .accessor(
            JsString::from("length"),
            Some(length_get),
            None,
            Attribute::all(),
        )
        .build();
    Ok(storage)
}

/// One `{key, value}` pair object (the entries mirror's row shape).
fn build_pair(context: &mut Context, key: JsString, value: JsString) -> JsResult<JsObject> {
    Ok(ObjectInitializer::new(context)
        .property(JsString::from("key"), key, Attribute::all())
        .property(JsString::from("value"), value, Attribute::all())
        .build())
}

/// Resolves `this` as a storage object and reads its hidden state — the
/// receiver gate (the D56/D76 marker discipline): a foreign or malformed
/// receiver is a `TypeError`. `who` names the call site in the failure
/// message. The returned kind is the state's validated discriminator.
fn require_storage_state(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, &'static str)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} must be called on a Storage object")))?;
    storage_state_of(&object, who, context)
}

/// The object-shaped half of the receiver gate: the hidden state's kind
/// discriminator decides validity (a missing, malformed, or foreign state
/// is the same `TypeError`).
fn storage_state_of(
    object: &JsObject,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, &'static str)> {
    let malformed = || type_error(format!("{who} must be called on a Storage object"));
    let value = object
        .get(JsString::from(STATE_PROPERTY), context)
        .map_err(|_| malformed())?;
    let state = value.as_object().ok_or_else(malformed)?;
    let kind_text: Option<String> = state
        .get(JsString::from("kind"), context)
        .ok()
        .and_then(|value| value.as_string().map(|text| text.to_std_string_lossy()));
    match kind_text.as_deref() {
        Some(KIND_LOCAL) => Ok((state, KIND_LOCAL)),
        Some(KIND_SESSION) => Ok((state, KIND_SESSION)),
        _ => Err(malformed()),
    }
}

/// The state's named array (`entries`/`queue`). Fail-closed on a
/// non-array value (the D56 class).
fn state_array(state: &JsObject, name: &str, context: &mut Context) -> JsResult<JsArray> {
    let value = state.get(JsString::from(name), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error(format!("the storage state's {name} list is malformed")))?;
    JsArray::from_object(object)
        .map_err(|_| type_error(format!("the storage state's {name} list is malformed")))
}

/// Reads one queued write op: `None` skips a malformed entry (the D56
/// scan posture — the queues are host-shaped).
fn read_write_op(value: &JsValue, context: &mut Context) -> JsResult<Option<StorageWriteOp>> {
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    let op_text: Option<String> = object
        .get(JsString::from("op"), context)
        .ok()
        .and_then(|value| value.as_string().map(|text| text.to_std_string_lossy()));
    let op = match op_text.as_deref() {
        Some(op) => op,
        None => return Ok(None),
    };
    let mut string_field = |name: &str| -> Option<String> {
        object
            .get(JsString::from(name), context)
            .ok()?
            .as_string()
            .map(|text| text.to_std_string_lossy())
    };
    match op {
        "set" => {
            let (Some(key), Some(value)) = (string_field("key"), string_field("value")) else {
                return Ok(None);
            };
            Ok(Some(StorageWriteOp::Set { key, value }))
        }
        "remove" => {
            let Some(key) = string_field("key") else {
                return Ok(None);
            };
            Ok(Some(StorageWriteOp::Remove { key }))
        }
        "clear" => Ok(Some(StorageWriteOp::Clear)),
        _ => Ok(None),
    }
}

/// The `localStorage.getItem(key)` method: the mirror's value for `key`,
/// or `null` when absent. Fail-closed on a borrowed receiver or a
/// non-string key (the v0 strict gate — the browser's DOMString coercion
/// is a recorded refinement).
fn storage_get_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "getItem", context)?;
    let key = require_string(args.get_or_undefined(0), "getItem")?;
    let entries = state_array(&state, "entries", context)?;
    let length = entries.length(context)?;
    for index in 0..length {
        let Some(pair) = entries.at(index as i64, context)?.as_object() else {
            continue;
        };
        let pair_key = pair
            .get(JsString::from("key"), context)?
            .as_string()
            .map(|text| text.to_std_string_lossy());
        if pair_key.as_deref() != Some(key.as_str()) {
            continue;
        }
        return Ok(pair
            .get(JsString::from("value"), context)?
            .as_string()
            .map(JsValue::from)
            .unwrap_or_else(JsValue::null));
    }
    Ok(JsValue::null())
}

/// The `localStorage.setItem(key, value)` method: the mirror takes the
/// write (an overwrite keeps the key's position) and the typed write
/// queues. Fail-closed on a borrowed receiver or non-string arguments.
fn storage_set_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "setItem", context)?;
    let key = require_string(args.get_or_undefined(0), "setItem")?;
    let value = require_string(args.get_or_undefined(1), "setItem")?;
    let entries = state_array(&state, "entries", context)?;
    let length = entries.length(context)?;
    let mut position = None;
    for index in 0..length {
        let Some(pair) = entries.at(index as i64, context)?.as_object() else {
            continue;
        };
        let pair_key = pair
            .get(JsString::from("key"), context)?
            .as_string()
            .map(|text| text.to_std_string_lossy());
        if pair_key.as_deref() == Some(key.as_str()) {
            position = Some(index);
            break;
        }
    }
    match position {
        // An overwrite keeps the key's position (the store's rowid
        // contract extends to the mirror): replace the pair's value.
        Some(index) => {
            let pair = entries
                .at(index as i64, context)?
                .as_object()
                .ok_or_else(|| type_error("the storage entries list is malformed"))?;
            pair.set(
                JsString::from("value"),
                JsString::from(value.as_str()),
                true,
                context,
            )?;
        }
        None => {
            let pair = build_pair(
                context,
                JsString::from(key.as_str()),
                JsString::from(value.as_str()),
            )?;
            entries.push(pair, context)?;
        }
    }
    enqueue_write(context, &state, "set", Some((key, value)))?;
    Ok(JsValue::undefined())
}

/// The `localStorage.removeItem(key)` method: the mirror drops the key
/// (idempotent) and the typed write queues. Fail-closed on a borrowed
/// receiver or a non-string key.
fn storage_remove_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "removeItem", context)?;
    let key = require_string(args.get_or_undefined(0), "removeItem")?;
    let entries = state_array(&state, "entries", context)?;
    let length = entries.length(context)?;
    let mut index = None;
    for candidate in 0..length {
        let Some(pair) = entries.at(candidate as i64, context)?.as_object() else {
            continue;
        };
        let pair_key = pair
            .get(JsString::from("key"), context)?
            .as_string()
            .map(|text| text.to_std_string_lossy());
        if pair_key.as_deref() == Some(key.as_str()) {
            index = Some(candidate);
            break;
        }
    }
    if let Some(index) = index {
        entries.splice(index as u32, Some(1), &[], context)?;
    }
    enqueue_write(context, &state, "remove", Some((key, String::new())))?;
    Ok(JsValue::undefined())
}

/// The `localStorage.clear()` method: the mirror empties (the array
/// replacement — the hydration `clear_children` precedent) and the typed
/// write queues. Fail-closed on a borrowed receiver.
fn storage_clear_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "clear", context)?;
    let entries = JsArray::new(context)?;
    state.set(
        JsString::from("entries"),
        JsObject::from(entries),
        true,
        context,
    )?;
    enqueue_write(context, &state, "clear", None)?;
    Ok(JsValue::undefined())
}

/// The `localStorage.key(index)` method: the mirror's key at `index`, or
/// `null` past the end. Fail-closed on a borrowed receiver or a
/// non-numeric/negative/out-of-range index (the v0 numeric gate — the
/// classList.item posture; the browser's ToUint32 coercion is recorded).
fn storage_key_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "key", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_number() {
        return Err(type_error("key expects a numeric index"));
    }
    let index = value.as_number().unwrap_or(f64::NAN);
    if !index.is_finite() || index < 0.0 || index > u32::MAX as f64 {
        return Err(type_error(
            "key expects a non-negative finite index within the u32 range",
        ));
    }
    let entries = state_array(&state, "entries", context)?;
    let pair = entries.at(index as i64, context)?;
    let Some(pair) = pair.as_object() else {
        return Ok(JsValue::null());
    };
    Ok(pair
        .get(JsString::from("key"), context)?
        .as_string()
        .map(JsValue::from)
        .unwrap_or_else(JsValue::null))
}

/// The `localStorage.length` getter: the mirror's entry count.
fn storage_length_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (state, _) = require_storage_state(this, "length", context)?;
    let entries = state_array(&state, "entries", context)?;
    let length = entries.length(context)?;
    // A JS array length caps at 2^32-1 by spec; the conversion only
    // fails on the absurd.
    let count = u32::try_from(length).map_err(|_| type_error("the storage length is malformed"))?;
    Ok(JsValue::from(count))
}

/// Enqueues one typed write op onto the storage's queue (the op shape
/// the drain's `read_write_op` reads back). `set`/`remove` carry the key
/// (and value); `clear` carries neither.
fn enqueue_write(
    context: &mut Context,
    state: &JsObject,
    op: &'static str,
    key_value: Option<(String, String)>,
) -> JsResult<()> {
    let queue = state_array(state, "queue", context)?;
    let op_object = match key_value {
        Some((key, value)) if op == "set" => ObjectInitializer::new(context)
            .property(JsString::from("op"), JsString::from(op), Attribute::all())
            .property(
                JsString::from("key"),
                JsString::from(key.as_str()),
                Attribute::all(),
            )
            .property(
                JsString::from("value"),
                JsString::from(value.as_str()),
                Attribute::all(),
            )
            .build(),
        Some((key, _)) => ObjectInitializer::new(context)
            .property(JsString::from("op"), JsString::from(op), Attribute::all())
            .property(
                JsString::from("key"),
                JsString::from(key.as_str()),
                Attribute::all(),
            )
            .build(),
        None => ObjectInitializer::new(context)
            .property(JsString::from("op"), JsString::from(op), Attribute::all())
            .build(),
    };
    queue.push(op_object, context)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};
    use crate::storage::{StorageWrite, StorageWriteKind, StorageWriteOp};

    /// An engine with the storage globals bound to a fresh origin.
    fn bound_engine() -> JsEngine {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .bind_storage("https://example.test", &[], &[])
            .expect("the storage binds");
        engine
    }

    /// Evaluates `source`, expecting a [`ScriptValue`].
    fn eval(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(source)
            .unwrap_or_else(|error| panic!("valid source expected: {error:?}"))
    }

    /// The queued writes as `(kind, op)`-shape tuples for comparison.
    fn write_shapes(writes: &[StorageWrite]) -> Vec<(&'static str, String)> {
        writes
            .iter()
            .map(|write| {
                let kind = match write.kind {
                    StorageWriteKind::Local => "local",
                    StorageWriteKind::Session => "session",
                };
                let op = match &write.op {
                    StorageWriteOp::Set { key, value } => format!("set {key}={value}"),
                    StorageWriteOp::Remove { key } => format!("remove {key}"),
                    StorageWriteOp::Clear => "clear".to_owned(),
                };
                (kind, op)
            })
            .collect()
    }

    #[test]
    fn should_install_the_storage_globals_when_storage_is_bound() {
        let mut engine = bound_engine();
        assert_eq!(
            eval(&mut engine, "typeof localStorage"),
            ScriptValue::String("object".to_owned())
        );
        assert_eq!(
            eval(&mut engine, "typeof sessionStorage"),
            ScriptValue::String("object".to_owned())
        );
        // The globals are stable identities (the browser shape) and distinct
        // from each other.
        assert_eq!(
            eval(&mut engine, "localStorage === localStorage"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            eval(&mut engine, "localStorage === sessionStorage"),
            ScriptValue::Boolean(false)
        );
        // A fresh binding is empty.
        assert_eq!(
            eval(&mut engine, "localStorage.length"),
            ScriptValue::Number(0.0)
        );
        assert_eq!(
            eval(&mut engine, "localStorage.getItem('x')"),
            ScriptValue::Null
        );
    }

    #[test]
    fn should_preload_the_bound_entries_when_storage_is_bound() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .bind_storage(
                "https://example.test",
                &[
                    ("a".to_owned(), "1".to_owned()),
                    ("b".to_owned(), "2".to_owned()),
                ],
                &[("s".to_owned(), "9".to_owned())],
            )
            .expect("the storage binds");
        assert_eq!(
            eval(
                &mut engine,
                "localStorage.getItem('a') + localStorage.getItem('b')"
            ),
            ScriptValue::String("12".to_owned())
        );
        assert_eq!(
            eval(&mut engine, "localStorage.length"),
            ScriptValue::Number(2.0)
        );
        assert_eq!(
            eval(
                &mut engine,
                "localStorage.key(0) + ',' + localStorage.key(1)"
            ),
            ScriptValue::String("a,b".to_owned()),
            "the preload keeps the entries' order"
        );
        assert_eq!(
            eval(&mut engine, "sessionStorage.getItem('s')"),
            ScriptValue::String("9".to_owned()),
            "the session entries preload separately"
        );
    }

    #[test]
    fn should_roundtrip_a_write_and_queue_it_when_set_then_get() {
        let mut engine = bound_engine();
        eval(
            &mut engine,
            "localStorage.setItem('a', '1'); window.__read = localStorage.getItem('a');",
        );
        assert_eq!(
            eval(&mut engine, "window.__read"),
            ScriptValue::String("1".to_owned()),
            "the write is synchronously visible (the in-memory mirror)"
        );
        let writes = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(
            write_shapes(&writes),
            vec![("local", "set a=1".to_owned())],
            "the write queues a typed local Set op"
        );
    }

    #[test]
    fn should_keep_the_first_position_when_a_key_is_overwritten() {
        // The store's rowid contract extends to the realm mirror: an
        // overwrite keeps the key's position; every write still queues.
        let mut engine = bound_engine();
        eval(
            &mut engine,
            "localStorage.setItem('a', '1'); localStorage.setItem('b', '2'); \
             localStorage.setItem('a', '3');",
        );
        assert_eq!(
            eval(
                &mut engine,
                "localStorage.key(0) + ',' + localStorage.key(1)"
            ),
            ScriptValue::String("a,b".to_owned()),
            "the overwritten key keeps its position"
        );
        assert_eq!(
            eval(&mut engine, "localStorage.getItem('a')"),
            ScriptValue::String("3".to_owned())
        );
        let writes = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(
            write_shapes(&writes),
            vec![
                ("local", "set a=1".to_owned()),
                ("local", "set b=2".to_owned()),
                ("local", "set a=3".to_owned()),
            ],
            "every write queues (the drain applies them in order)"
        );
    }

    #[test]
    fn should_queue_remove_and_clear_when_the_methods_run() {
        let mut engine = bound_engine();
        eval(
            &mut engine,
            "localStorage.setItem('a', '1'); localStorage.removeItem('a'); \
             window.__gone = localStorage.getItem('a');",
        );
        assert_eq!(eval(&mut engine, "window.__gone"), ScriptValue::Null);
        eval(
            &mut engine,
            "localStorage.setItem('b', '2'); localStorage.clear();",
        );
        assert_eq!(
            eval(&mut engine, "localStorage.length"),
            ScriptValue::Number(0.0)
        );
        assert_eq!(
            eval(&mut engine, "localStorage.getItem('b')"),
            ScriptValue::Null
        );
        let writes = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(
            write_shapes(&writes),
            vec![
                ("local", "set a=1".to_owned()),
                ("local", "remove a".to_owned()),
                ("local", "set b=2".to_owned()),
                ("local", "clear".to_owned()),
            ],
            "remove and clear queue their ops in order"
        );
    }

    #[test]
    fn should_keep_local_and_session_writes_separate_when_both_kinds_write() {
        let mut engine = bound_engine();
        eval(
            &mut engine,
            "localStorage.setItem('a', '1'); sessionStorage.setItem('s', '9');",
        );
        // The storages are independent mirrors.
        assert_eq!(
            eval(&mut engine, "sessionStorage.getItem('a')"),
            ScriptValue::Null,
            "the session storage never sees the local write"
        );
        assert_eq!(
            eval(&mut engine, "localStorage.getItem('s')"),
            ScriptValue::Null,
            "the local storage never sees the session write"
        );
        let writes = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(
            write_shapes(&writes),
            vec![
                ("local", "set a=1".to_owned()),
                ("session", "set s=9".to_owned()),
            ],
            "each write carries its storage's kind"
        );
    }

    #[test]
    fn should_fail_closed_with_a_type_error_when_a_method_receiver_is_borrowed() {
        // The D56/D76 receiver-marker discipline: the method shims are
        // function pointers, so a foreign receiver fails through the
        // hidden state gate.
        let mut engine = bound_engine();
        for source in [
            "localStorage.getItem.call({}, 'k');",
            "localStorage.setItem.call(42, 'k', 'v');",
            "sessionStorage.key.call('x', 0);",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("the borrowed receiver fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_arguments_are_not_strings() {
        // The Web IDL argument gate (the v0 strict shape — the browser's
        // DOMString coercion is a recorded refinement).
        let mut engine = bound_engine();
        for source in [
            "localStorage.setItem(42, 'v');",
            "localStorage.setItem('k', 42);",
            "localStorage.getItem(42);",
            "localStorage.removeItem(42);",
            "localStorage.key('x');",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("the non-string argument fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
        // The gated calls queued nothing.
        assert!(
            engine
                .take_storage_writes()
                .expect("the drain resolves")
                .is_empty()
        );
    }

    #[test]
    fn should_take_the_queue_once_when_storage_writes_are_drained() {
        // The drain is a take: the queues empty, and later writes queue
        // again (the queue is reusable).
        let mut engine = bound_engine();
        eval(&mut engine, "localStorage.setItem('a', '1');");
        let first = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(first.len(), 1);
        let second = engine.take_storage_writes().expect("the drain resolves");
        assert!(second.is_empty(), "the take consumed the queue");
        eval(&mut engine, "sessionStorage.setItem('s', '2');");
        let third = engine.take_storage_writes().expect("the drain resolves");
        assert_eq!(third.len(), 1, "the queue refills after the drain");
    }

    #[test]
    fn should_report_no_storage_and_no_writes_when_unbound() {
        // The file/default-page posture: no origin, no globals — and the
        // drain is a graceful no-op (the tick drains every page).
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            eval(&mut engine, "typeof localStorage"),
            ScriptValue::String("undefined".to_owned())
        );
        assert_eq!(
            eval(&mut engine, "typeof sessionStorage"),
            ScriptValue::String("undefined".to_owned())
        );
        assert!(
            engine
                .take_storage_writes()
                .expect("the unbound drain resolves")
                .is_empty()
        );
    }

    #[test]
    fn should_fail_closed_when_binding_storage_twice() {
        // One bind per engine (the page-load lifecycle — a navigation
        // builds a fresh realm): a second bind fails closed.
        let mut engine = bound_engine();
        let error = engine
            .bind_storage("https://other.test", &[], &[])
            .expect_err("the second bind fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine error, got {error:?}"
        );
    }

    #[test]
    fn should_report_null_for_an_out_of_range_key_index() {
        let mut engine = bound_engine();
        assert_eq!(eval(&mut engine, "localStorage.key(0)"), ScriptValue::Null);
        eval(&mut engine, "localStorage.setItem('a', '1');");
        assert_eq!(eval(&mut engine, "localStorage.key(1)"), ScriptValue::Null);
        // The v0 numeric index gate (the classList.item posture): a
        // non-numeric index is a TypeError.
        assert!(
            engine
                .evaluate("localStorage.key(-1);")
                .expect_err("the negative index fails closed")
                .to_string()
                .contains("javascript runtime error")
        );
    }
}
