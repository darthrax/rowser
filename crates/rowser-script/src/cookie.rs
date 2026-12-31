//! The `document.cookie` surface: the realm-side cookie accessor over
//! the D65 jar's data shape (docs/decisions.md D84, leg 76).
//!
//! The slice closes the recorded script-visibility gap — D65: "SameSite/
//! HttpOnly are stored but not enforced (no request-policy/script-
//! visibility seam yet)" and D80: "HttpOnly is still not script-visibility
//! enforced (D65 — the realm carries no `document.cookie` surface —
//! recorded)": a page's script reads and writes the jar's cookies for
//! its own origin through the standard `document.cookie` accessor.
//!
//! The shape follows the D79 storage pattern (the synchronous-read
//! question D77 recorded, answered here for cookies):
//!
//! - **The synchronous read shape** — the realm carries the visible
//!   header string (the `name=value; ...` mirror the host pushed); the
//!   getter reads it synchronously. Every setter enqueues the raw string
//!   onto a hidden queue and upserts the `name=value` pair into the
//!   mirror optimistically (the read-after-write shape — the host's
//!   drain re-pushes the jar's authoritative header at the next drain
//!   point, the correction shape).
//! - **The bind preload** — [`JsEngine::bind_cookies`] installs the
//!   state with the host's computed visible header (the jar's
//!   `visible_header` — HttpOnly excluded); the windowed app reads it
//!   from the navigation surface's jar at both surface-build sites.
//! - **The write drain** — the app takes the queue at the page-load
//!   checkpoint, every event-loop tick, before a realm replacement, and
//!   at exit flush ([`JsEngine::take_cookie_writes`] — a **take**); the
//!   host parses each string with the D65 `parse_set_cookie` and stores
//!   it through `CookieJar::insert_script` (the HttpOnly rules ride
//!   there — cookie policy stays in rowser-net, the D65 posture).
//! - **The origin production** — the app produces the setting host (the
//!   page URL's host) and binds; the realm never guesses one. A page
//!   without a URL (file/default) carries no cookie binding — the
//!   accessor reads `""` and writes are inert (the recorded posture —
//!   no file-origin policy is invented, the D79 rationale extends).
//!
//! The accessor rides the D56/D58 hidden-state discipline: the state
//! (`__rowser_script_cookie_state` — `mirror`/`queue`) lives on the
//! document object under a hidden property; the shims are safe function
//! pointers (the workspace denies `unsafe_code`) that gate the receiver
//! through the DOM document kind — a borrowed or malformed receiver is
//! a `TypeError`. Fail-closed throughout: nothing panics, and no
//! vendored-engine type crosses this crate's API.

use boa_engine::{
    Context, JsError, JsObject, JsResult, JsString, JsValue,
    object::{ObjectInitializer, builtins::JsArray},
    property::Attribute,
};

use crate::dom::{KIND_DOCUMENT, node_state, require_string, state_kind, type_error};
use crate::engine::{JsEngine, ScriptError, classify};

/// Maps a vendored-engine failure onto the seam taxonomy (the D56/D73
/// call-site posture — every binding owns every error it maps).
fn seam_error(error: JsError) -> ScriptError {
    classify(&error)
}

/// The hidden document property carrying the cookie state (`mirror`/
/// `queue`). Present only while the realm is bound — page script could
/// inspect or tamper with it: the recorded D56 class.
const COOKIE_STATE_PROPERTY: &str = "__rowser_script_cookie_state";

/// The minimal name/value extraction (the realm-side mirror shape — the
/// host's drain re-parses the raw string with the D65 `parse_set_cookie`
/// and owns the cookie policy): the pair is the trimmed text around the
/// first `=`, cut at the first `;`. `None` when the string carries no
/// pair (no `=` or an empty name — the browser silently ignores those).
fn minimal_pair(raw: &str) -> Option<(&str, &str)> {
    let (name_raw, rest) = raw.split_once('=')?;
    let name = name_raw.trim();
    if name.is_empty() {
        return None;
    }
    let value = rest.split(';').next().unwrap_or_default().trim();
    Some((name, value))
}

/// The optimistic mirror upsert: replaces the pair whose name matches
/// (the mirror's canonical `name=value; ...` shape — the D65 serializer)
/// or appends the new pair. The host's drain re-pushes the jar's
/// authoritative header at the next drain point (the correction shape —
/// a blocked or expiring write is settled there).
fn upsert_pair(mirror: &str, name: &str, value: &str) -> String {
    let pair = format!("{name}={value}");
    if mirror.is_empty() {
        return pair;
    }
    let mut pairs: Vec<String> = mirror.split("; ").map(str::to_owned).collect();
    match pairs.iter().position(|existing| {
        existing
            .split_once('=')
            .is_some_and(|(existing_name, _)| existing_name == name)
    }) {
        Some(position) => pairs[position] = pair,
        None => pairs.push(pair),
    }
    pairs.join("; ")
}

/// The receiver gate: `this` must be the realm's document node (the
/// D56/D76 receiver-marker discipline — a borrowed or foreign receiver
/// fails through the DOM kind gate).
pub(crate) fn require_document(
    this: &JsValue,
    context: &mut Context,
    accessor: &str,
) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("the {accessor} accessor expects the document node")))?;
    let state = node_state(&object, context)?;
    let kind = state_kind(&state, context)?;
    if kind != KIND_DOCUMENT {
        return Err(type_error(format!(
            "the {accessor} accessor expects the document node"
        )));
    }
    Ok(object)
}

/// The document's hidden cookie state (`mirror`/`queue`): `None` while
/// the realm carries no cookie binding (the unbound posture — the
/// accessor reads the empty header and writes are inert); a non-object
/// state fails closed (the tampered D56 class).
fn cookie_state(document: &JsObject, context: &mut Context) -> JsResult<Option<JsObject>> {
    let value = document.get(JsString::from(COOKIE_STATE_PROPERTY), context)?;
    if value.is_undefined() {
        return Ok(None);
    }
    value
        .as_object()
        .map(Some)
        .ok_or_else(|| type_error("the cookie state is malformed"))
}

/// The state's `queue` array. Fail-closed on a non-array queue (the
/// tampered D56 class).
fn state_queue(state: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = state.get(JsString::from("queue"), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the cookie state's queue is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the cookie state's queue is malformed"))
}

/// The state's `mirror` string. Fail-closed on a non-string mirror (the
/// tampered D56 class).
fn state_mirror(state: &JsObject, context: &mut Context) -> JsResult<String> {
    let value = state.get(JsString::from("mirror"), context)?;
    if !value.is_string() {
        return Err(type_error("the cookie state's mirror is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// The realm's `document` global. Fail-closed on a missing or malformed
/// document (the D56 class — the realm is built by the DOM bridge
/// install, [`crate::dom::install`]).
fn realm_document(context: &mut Context) -> Result<JsObject, ScriptError> {
    context
        .global_object()
        .get(JsString::from("document"), context)
        .map_err(seam_error)?
        .as_object()
        .ok_or_else(|| ScriptError::Engine("the realm carries no document".to_owned()))
}

/// The `document.cookie` getter: the bound visible header (`""` while the
/// realm carries no cookie binding — the unbound posture).
pub(crate) fn cookie_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = require_document(this, context, "cookie")?;
    match cookie_state(&document, context)? {
        Some(state) => Ok(JsValue::from(JsString::from(state_mirror(
            &state, context,
        )?))),
        None => Ok(JsValue::from(JsString::from(""))),
    }
}

/// The `document.cookie` setter: enqueues the raw string onto the hidden
/// write queue (the host's drain parses it with the D65 parser — the
/// cookie policy stays in rowser-net) and upserts the `name=value` pair
/// into the mirror optimistically (the read-after-write shape). The
/// strict string gate is the D79 posture (the browser's DOMString
/// coercion is a recorded refinement); a string without a name=value
/// pair is silently ignored (the browser shape).
pub(crate) fn cookie_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = require_document(this, context, "cookie")?;
    let Some(state) = cookie_state(&document, context)? else {
        // Unbound: the write has no origin to land — the inert shape.
        return Ok(JsValue::undefined());
    };
    let raw = require_string(
        args.first()
            .ok_or_else(|| type_error("the cookie setter expects a value"))?,
        "the cookie value",
    )?;
    let Some((name, value)) = minimal_pair(&raw) else {
        // The browser shape: a string without a name=value pair is
        // ignored — no write, no mirror change.
        return Ok(JsValue::undefined());
    };
    let queue = state_queue(&state, context)?;
    queue.push(JsValue::from(JsString::from(raw.clone())), context)?;
    let mirror = state_mirror(&state, context)?;
    let updated = upsert_pair(&mirror, name, value);
    state.set(
        JsString::from("mirror"),
        JsValue::from(JsString::from(updated)),
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

impl JsEngine {
    /// Binds the realm's `document.cookie` surface (D84): installs the
    /// hidden state with the given visible header preloaded (the host's
    /// bind shape — the windowed app reads it from the navigation
    /// surface's jar via [`CookieJar::visible_header`], HttpOnly
    /// excluded).
    ///
    /// One bind per engine (the page-load lifecycle — a navigation builds
    /// a fresh realm): a second bind fails closed as a
    /// [`ScriptError::Engine`]. An engine that was never bound carries
    /// no cookie state — the accessor reads `""` and writes are inert
    /// (the file/default-page posture — no file-origin policy is
    /// invented, the D79 rationale extends).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine.bind_cookies("sess=abc").expect("the cookies bind");
    /// assert_eq!(
    ///     engine
    ///         .evaluate("document.cookie")
    ///         .expect("valid source"),
    ///     ScriptValue::String("sess=abc".to_owned()),
    /// );
    /// engine
    ///     .evaluate("document.cookie = 'theme=dark';")
    ///     .expect("valid source");
    /// assert_eq!(
    ///     engine.take_cookie_writes().expect("the drain resolves"),
    ///     vec!["theme=dark".to_owned()],
    /// );
    /// ```
    pub fn bind_cookies(&mut self, visible: &str) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let document = realm_document(context)?;
        if cookie_state(&document, context)
            .map_err(seam_error)?
            .is_some()
        {
            return Err(ScriptError::Engine(
                "cookies are already bound to this realm".to_owned(),
            ));
        }
        let queue = JsArray::new(context).map_err(seam_error)?;
        let state = ObjectInitializer::new(context)
            .property(
                JsString::from("mirror"),
                JsValue::from(JsString::from(visible)),
                Attribute::all(),
            )
            .property(
                JsString::from("queue"),
                JsObject::from(queue),
                Attribute::all(),
            )
            .build();
        document
            .set(JsString::from(COOKIE_STATE_PROPERTY), state, true, context)
            .map_err(seam_error)?;
        Ok(())
    }

    /// The queued cookie writes in registration order (D84) — the host
    /// drain's snapshot. The read is a **take**: the queue empties after
    /// the call (the writes carry no callback, and the drain is atomic
    /// within one tick — the D79 posture). The raw strings ride verbatim
    /// (the host parses them with the D65 `parse_set_cookie` — the
    /// cookie policy stays in rowser-net). An unbound realm reports no
    /// writes (the tick drains every page); a malformed queue entry is
    /// skipped rather than reported — the D56 skip posture (the queue is
    /// host-shaped; page tampering is the recorded D56 class).
    pub fn take_cookie_writes(&mut self) -> Result<Vec<String>, ScriptError> {
        let context = &mut self.context;
        let document = realm_document(context)?;
        let Some(state) = cookie_state(&document, context).map_err(seam_error)? else {
            // Unbound: the tick drains every page — a graceful no-op.
            return Ok(Vec::new());
        };
        let queue = state_queue(&state, context).map_err(seam_error)?;
        let length = queue.length(context).map_err(seam_error)?;
        let mut writes = Vec::new();
        for index in 0..length {
            // JS array lengths cap at 2^32-1, so the index always fits an i64.
            let value = queue.at(index as i64, context).map_err(seam_error)?;
            if let Some(text) = value.as_string() {
                writes.push(text.to_std_string_lossy());
            }
        }
        // Empty the queue (the array replacement — the storage drain's
        // precedent: arrays have no in-place clear in the safe API).
        let empty = JsArray::new(context).map_err(seam_error)?;
        state
            .set(
                JsString::from("queue"),
                JsObject::from(empty),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(writes)
    }

    /// Re-pushes the jar's authoritative visible header into the realm's
    /// mirror (D84): the host's drain calls it after applying the queued
    /// writes (and the tick calls it even with an empty queue — the
    /// fetch drain's `Set-Cookie` headers land in the jar host-side, and
    /// the mirror tracks the jar, not the optimistic writes). Fails
    /// closed without a cookie state (the app binds before it syncs).
    pub fn sync_cookie_visibility(&mut self, visible: &str) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let document = realm_document(context)?;
        let Some(state) = cookie_state(&document, context).map_err(seam_error)? else {
            return Err(ScriptError::Engine(
                "the realm carries no cookie surface to sync".to_owned(),
            ));
        };
        state
            .set(
                JsString::from("mirror"),
                JsValue::from(JsString::from(visible)),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};

    /// An engine with the cookie surface bound to the given visible
    /// header (the host's bind shape — the app reads it from the jar).
    fn bound_engine(visible: &str) -> JsEngine {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.bind_cookies(visible).expect("the cookies bind");
        engine
    }

    #[test]
    fn should_expose_an_empty_cookie_string_when_the_realm_is_unbound() {
        // The accessor rides every document (the browser shape —
        // `document.cookie` is always a string); an unbound realm reads
        // the empty header and writes are inert.
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("typeof document.cookie")
                .expect("valid source"),
            ScriptValue::String("string".to_owned())
        );
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String(String::new())
        );
        engine
            .evaluate("document.cookie = 'x=1';")
            .expect("the inert write does not throw");
        assert!(
            engine
                .take_cookie_writes()
                .expect("the drain resolves")
                .is_empty(),
            "an unbound write enqueues nothing"
        );
    }

    #[test]
    fn should_read_the_bound_visible_header_when_cookies_are_bound() {
        let mut engine = bound_engine("a=1; b=2");
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String("a=1; b=2".to_owned())
        );
    }

    #[test]
    fn should_enqueue_a_write_and_upsert_the_mirror_when_a_cookie_is_set() {
        let mut engine = bound_engine("a=1; b=2");
        engine
            .evaluate("document.cookie = 'c=3';")
            .expect("valid source");
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String("a=1; b=2; c=3".to_owned()),
            "the optimistic upsert shows the write immediately (the read-after-write shape)"
        );
        let writes = engine.take_cookie_writes().expect("the drain resolves");
        assert_eq!(writes, vec!["c=3".to_owned()]);
        assert!(
            engine
                .take_cookie_writes()
                .expect("the drain resolves")
                .is_empty(),
            "the take empties the queue (the D79 posture)"
        );
    }

    #[test]
    fn should_replace_an_existing_pair_when_the_name_matches() {
        let mut engine = bound_engine("a=1; b=2");
        engine
            .evaluate("document.cookie = 'a=9';")
            .expect("valid source");
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String("a=9; b=2".to_owned())
        );
    }

    #[test]
    fn should_silently_ignore_a_pair_without_a_name_when_the_value_malformed() {
        // The browser shape: a cookie string without a name=value pair
        // is ignored — no write, no mirror change, no throw.
        let mut engine = bound_engine("a=1");
        for source in [
            "document.cookie = '=1';",
            "document.cookie = 'novalue';",
            "document.cookie = '  =1';",
        ] {
            engine
                .evaluate(source)
                .expect("the ignored write does not throw");
        }
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String("a=1".to_owned())
        );
        assert!(
            engine
                .take_cookie_writes()
                .expect("the drain resolves")
                .is_empty()
        );
    }

    #[test]
    fn should_fail_closed_when_the_value_is_not_a_string() {
        // The D79 strict-argument posture — the browser's DOMString
        // coercion is a recorded refinement.
        let mut engine = bound_engine("a=1");
        let error = engine
            .evaluate("document.cookie = 42;")
            .expect_err("the non-string value fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_a_borrowed_receiver_reads_the_accessor() {
        // The D56/D76 receiver-marker discipline: the shims are function
        // pointers, so a foreign receiver fails through the DOM kind gate.
        let mut engine = bound_engine("a=1");
        for source in [
            "Object.getOwnPropertyDescriptor(document, 'cookie').get.call({});",
            "Object.getOwnPropertyDescriptor(document, 'cookie').get.call(42);",
            "Object.getOwnPropertyDescriptor(document, 'cookie').set.call(document.body, 'x=1');",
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
    fn should_replace_the_mirror_when_the_host_syncs_visibility() {
        let mut engine = bound_engine("a=1");
        engine
            .sync_cookie_visibility("b=2; c=3")
            .expect("the sync resolves");
        assert_eq!(
            engine.evaluate("document.cookie").expect("valid source"),
            ScriptValue::String("b=2; c=3".to_owned())
        );
    }

    #[test]
    fn should_fail_closed_when_binding_cookies_twice() {
        let mut engine = bound_engine("a=1");
        let error = engine
            .bind_cookies("b=2")
            .expect_err("the second bind fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine error, got {error:?}"
        );
    }
}
