//! The realm-side `HTMLTrackElement` surface v0 (leg 179 — the captions
//! floor's first consumer leg, D187): the JS-observable `<track>` element
//! surface the D186 WebVTT parser's consumer legs ride.
//!
//! The shape follows the D172 realm-surface precedent (the module's own
//! `media.rs` sibling) and the D56/D57/D58 hidden-state discipline: a
//! track element carries a hidden track-state object (primitive fields —
//! the `src`/`kind`/`srclang`/`label` strings + the `default` flag +
//! the D190 ready-state/mode/TextTrack fields); the surface (the
//! `src`/`kind`/`srclang`/`label`/`default`/`track` accessors) rides
//! `<track>` only; the state-relevant attributes seed the element state
//! at hydration (the page-load shape — the `default` attribute rides
//! presence per the HTML boolean convention, the D172 recorded shape).
//!
//! The v0 surface is getter-only: attribute writes after hydration are
//! inert (the D172 attribute re-seeding refinement extends — recorded).
//! Leg 182 (D190) landed the `track` property: a stable `TextTrack`
//! object whose `readyState`/`mode`/`label`/`kind`/`srclang` accessors
//! read the hidden track state, plus the `note_ready_state` host-feed
//! seam the captions fetch pass drives (LOADED after a successful parse,
//! ERROR after a load/parse failure). The cue list, mode selection,
//! and the event vocabulary ride later legs (the D186 recorded map).
//!
//! The discovery seam ([`track_intents`] / [`JsEngine::media_track_intents`])
//! mirrors the D173 load-intent read side: every `<track>` in tree order
//! with its media-pairing record — the nearest `<audio>`/`<video>`
//! ancestor's which-th index in the D172 enumeration (`None` — an orphan
//! track, the D26 honest posture). The captions host-fetch leg pairs each
//! track's fetched cues with the media element through the token.
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D187.

use boa_engine::{
    Context, JsObject, JsResult, JsString, JsValue, object::ObjectInitializer,
    object::builtins::JsFunction, property::Attribute,
};

use crate::dom::{
    KIND_ELEMENT, native_function, node_state, state_attrs, state_kids, state_kind, type_error,
};

/// The hidden property on a track element carrying its track state (the
/// D56 hidden-state discipline — page script could inspect or tamper
/// with it; the v0 realm has no isolation beyond the seam).
const TRACK_PROPERTY: &str = "__rowser_script_track";

// The hidden track-state fields (primitives).
const FIELD_SRC: &str = "src";
const FIELD_KIND: &str = "kind";
const FIELD_SRCLANG: &str = "srclang";
const FIELD_LABEL: &str = "label";
const FIELD_DEFAULT: &str = "default";
const FIELD_READY_STATE: &str = "ready_state";
const FIELD_MODE: &str = "mode";
const FIELD_TEXT_TRACK: &str = "text_track";

/// The TextTrack ready-state vocabulary (the HTML spec's numeric tokens).
const READY_STATE_NOT_LOADED: u8 = 0;
const READY_STATE_ERROR: u8 = 3;

/// The host-visible discovery record for one realm `<track>` element (the
/// D187 discovery seam — the captions host-fetch leg's read side): plain
/// primitives only — no media-crate type crosses the realm boundary (the
/// D56 hidden-state discipline's corollary — the D173 shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTrackIntent {
    /// The which-th index of the nearest `<audio>`/`<video>` ancestor in
    /// the tree-order media enumeration (`None` — the track carries no
    /// media ancestor; the D172 enumeration the host wiring leg pairs
    /// against).
    pub media_which: Option<usize>,
    /// The kind token as seeded (`None` — the attribute never rode).
    pub kind: Option<String>,
    /// The source as seeded (`None` — the attribute never rode).
    pub src: Option<String>,
    /// The label as seeded (`None` — the attribute never rode).
    pub label: Option<String>,
    /// The srclang as seeded (`None` — the attribute never rode).
    pub srclang: Option<String>,
    /// The default flag (the HTML boolean convention — presence).
    pub default: bool,
}

/// Whether a tag names a track element (`<track>` — the
/// case-insensitive comparison; the parser's lowercased contract rides,
/// and the hand-built document's verbatim names align).
pub(crate) fn is_track_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("track")
}

/// Initializes one track element's hidden state: the unset posture (every
/// string field null — the attribute never rode; the `default` flag
/// false). The hydration seed and the surface shims ride it.
pub(crate) fn init_track_state(element: &JsObject, context: &mut Context) -> JsResult<()> {
    let state = ObjectInitializer::new(context)
        .property(JsString::from(FIELD_SRC), JsValue::null(), Attribute::all())
        .property(
            JsString::from(FIELD_KIND),
            JsValue::null(),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_SRCLANG),
            JsValue::null(),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_LABEL),
            JsValue::null(),
            Attribute::all(),
        )
        .property(JsString::from(FIELD_DEFAULT), false, Attribute::all())
        .property(
            JsString::from(FIELD_READY_STATE),
            READY_STATE_NOT_LOADED,
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_MODE),
            JsString::from("disabled"),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_TEXT_TRACK),
            JsValue::null(),
            Attribute::all(),
        )
        .build();

    // The stable TextTrack object (the D190 realm-surface seat): its
    // accessors read the track state through a hidden back-reference,
    // so `track.track === track.track` holds and the host feed can move
    // the ready state under the same object.
    let ready_state_get = native_function(context, "readyState", text_track_ready_state_get_shim);
    let mode_get = native_function(context, "mode", text_track_mode_get_shim);
    let label_get = native_function(context, "label", text_track_label_get_shim);
    let kind_get = native_function(context, "kind", text_track_kind_get_shim);
    let srclang_get = native_function(context, "srclang", text_track_srclang_get_shim);
    let text_track = ObjectInitializer::new(context)
        .accessor(
            JsString::from("readyState"),
            Some(ready_state_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("mode"),
            Some(mode_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("label"),
            Some(label_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("kind"),
            Some(kind_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("srclang"),
            Some(srclang_get),
            None,
            Attribute::all(),
        )
        .property(
            JsString::from(TRACK_PROPERTY),
            JsValue::from(state.clone()),
            Attribute::all(),
        )
        .build();
    state_set(&state, FIELD_TEXT_TRACK, JsValue::from(text_track), context)?;
    element
        .set(JsString::from(TRACK_PROPERTY), state, true, context)
        .map(|_| ())
}

/// The pre-built track surface handles (built per track element — the
/// shims carry no captured state; the receiver gate reads the hidden
/// state at call time, the D56/D76 posture).
pub(crate) struct TrackSurface {
    src_get: JsFunction,
    kind_get: JsFunction,
    srclang_get: JsFunction,
    label_get: JsFunction,
    default_get: JsFunction,
    track_get: JsFunction,
}

/// Builds the track surface's function handles (the `build_element`
/// precedent: every function is built before the initializer borrows the
/// context).
pub(crate) fn build_track_surface(context: &mut Context) -> JsResult<TrackSurface> {
    Ok(TrackSurface {
        src_get: native_function(context, "src", src_get_shim),
        kind_get: native_function(context, "kind", kind_get_shim),
        srclang_get: native_function(context, "srclang", srclang_get_shim),
        label_get: native_function(context, "label", label_get_shim),
        default_get: native_function(context, "default", default_get_shim),
        track_get: native_function(context, "track", track_get_shim),
    })
}

/// Attaches the track surface (the accessors) onto a track element's
/// initializer — the surface rides `<track>` only. The v0 shape is
/// getter-only (the attribute writes after hydration are inert — the
/// D172 attribute re-seeding refinement extends; recorded in D187).
pub(crate) fn attach_track_surface(initializer: &mut ObjectInitializer<'_>, surface: TrackSurface) {
    initializer
        .accessor(
            JsString::from("src"),
            Some(surface.src_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("kind"),
            Some(surface.kind_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("srclang"),
            Some(surface.srclang_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("label"),
            Some(surface.label_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("default"),
            Some(surface.default_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("track"),
            Some(surface.track_get),
            None,
            Attribute::all(),
        );
}

/// Seeds one track element's state from its reflected attributes (the
/// hydration page-load shape): the string attributes (`src`/`kind`/
/// `srclang`/`label`) ride verbatim (the lossy UTF-8 shape — the D172
/// `src` seed's); the `default` attribute rides presence (the HTML
/// boolean convention — the value never gates; the D172 recorded shape).
pub(crate) fn seed_track_attributes(element: &JsObject, context: &mut Context) -> JsResult<()> {
    let (_, state) = require_track(&JsValue::from(element.clone()), "the track seed", context)?;
    let node = node_state(element, context)?;
    let attrs = state_attrs(&node, context)?;

    for field in [FIELD_SRC, FIELD_KIND, FIELD_SRCLANG, FIELD_LABEL] {
        let value = attrs.get(JsString::from(field), context)?;
        if let Some(text) = value.as_string() {
            state_set(
                &state,
                field,
                JsValue::from(JsString::from(text.to_std_string_lossy())),
                context,
            )?;
        }
    }
    let default = attrs.get(JsString::from(FIELD_DEFAULT), context)?;
    if !default.is_undefined() {
        state_set(&state, FIELD_DEFAULT, JsValue::from(true), context)?;
    }
    Ok(())
}

// --- the hidden-state field helpers --------------------------------------

/// Reads one hidden track-state field (fail-closed on a missing state —
/// the D56 class).
fn state_get(state: &JsObject, field: &str, context: &mut Context) -> JsResult<JsValue> {
    state.get(JsString::from(field), context)
}

/// Writes one hidden track-state field.
fn state_set(state: &JsObject, field: &str, value: JsValue, context: &mut Context) -> JsResult<()> {
    state
        .set(JsString::from(field), value, true, context)
        .map(|_| ())
}

/// An optional string field (null — the attribute never rode; fail-closed
/// on a tampered non-string — the D56 class).
fn get_optional_string(
    state: &JsObject,
    field: &str,
    context: &mut Context,
) -> JsResult<Option<String>> {
    let value = state_get(state, field, context)?;
    if value.is_null() {
        return Ok(None);
    }
    match value.as_string() {
        Some(text) => Ok(Some(text.to_std_string_lossy())),
        None => Err(type_error("the track state's string field is malformed")),
    }
}

/// A boolean field (fail-closed on a tampered non-boolean — the D56
/// class).
fn get_bool(state: &JsObject, field: &str, context: &mut Context) -> JsResult<bool> {
    let value = state_get(state, field, context)?;
    if !value.is_boolean() {
        return Err(type_error("the track state's flag is malformed"));
    }
    Ok(value.as_boolean().unwrap_or(false))
}

// --- the receiver gate ----------------------------------------------------

/// Resolves `this` as a track element: the object + its hidden track
/// state. Fail-closed on a foreign receiver or a detached call (the
/// D56/D76 receiver-gate class).
fn require_track(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, JsObject)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a track element")))?;
    let value = object.get(JsString::from(TRACK_PROPERTY), context)?;
    let state = value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} requires a track element")))?;
    Ok((object, state))
}

// --- the surface shims ----------------------------------------------------

/// `src` getter — the content attribute reflects (the empty string when
/// the attribute never rode — the spec's IDL shape).
fn src_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `src` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_SRC, context)?.unwrap_or_default(),
    )))
}

/// `kind` getter — the content attribute reflects (the empty string when
/// the attribute never rode — the spec's IDL shape).
fn kind_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `kind` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_KIND, context)?.unwrap_or_default(),
    )))
}

/// `srclang` getter — the content attribute reflects (the empty string
/// when the attribute never rode — the spec's IDL shape).
fn srclang_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `srclang` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_SRCLANG, context)?.unwrap_or_default(),
    )))
}

/// `label` getter — the content attribute reflects (the empty string
/// when the attribute never rode — the spec's IDL shape).
fn label_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `label` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_LABEL, context)?.unwrap_or_default(),
    )))
}

/// `default` getter — the HTML boolean flag (false when the attribute
/// never rode).
fn default_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `default` accessor", context)?;
    Ok(JsValue::from(get_bool(&state, FIELD_DEFAULT, context)?))
}

/// `track` getter — the stable TextTrack object (the D190 realm-surface
/// seat). Fail-closed on a malformed hidden field (the D56 class).
fn track_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_track(this, "the track `track` accessor", context)?;
    let value = state_get(&state, FIELD_TEXT_TRACK, context)?;
    let text_track = value
        .as_object()
        .ok_or_else(|| type_error("the track element's TextTrack object is malformed"))?;
    Ok(JsValue::from(text_track))
}

/// Resolves a TextTrack receiver's hidden track state through its
/// back-reference (fail-closed on a foreign or detached receiver — the
/// D56/D76 class).
fn require_text_track(this: &JsValue, who: &str, context: &mut Context) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a TextTrack")))?;
    let value = object.get(JsString::from(TRACK_PROPERTY), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} requires a TextTrack")))
}

/// The TextTrack `readyState` getter (the numeric HTML token).
fn text_track_ready_state_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `readyState` accessor", context)?;
    let value = state_get(&state, FIELD_READY_STATE, context)?;
    if !value.is_number() {
        return Err(type_error("the track state's ready state is malformed"));
    }
    Ok(value)
}

/// The TextTrack `mode` getter (the v0 read-only surface).
fn text_track_mode_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `mode` accessor", context)?;
    let value = state_get(&state, FIELD_MODE, context)?;
    match value.as_string() {
        Some(text) => Ok(JsValue::from(JsString::from(text.to_std_string_lossy()))),
        None => Err(type_error("the track state's mode is malformed")),
    }
}

/// The TextTrack `label` getter (the track element's label reflects).
fn text_track_label_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `label` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_LABEL, context)?.unwrap_or_default(),
    )))
}

/// The TextTrack `kind` getter (the track element's kind reflects).
fn text_track_kind_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `kind` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_KIND, context)?.unwrap_or_default(),
    )))
}

/// The TextTrack `srclang` getter (the track element's srclang reflects).
fn text_track_srclang_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `srclang` accessor", context)?;
    Ok(JsValue::from(JsString::from(
        get_optional_string(&state, FIELD_SRCLANG, context)?.unwrap_or_default(),
    )))
}

/// The host-feed seam: writes the track's ready state (the captions
/// fetch pass rides it — loaded after a successful parse, errored after
/// a load/parse failure). The ready-state vocabulary is gated here
/// (the D56 class); the mode stays the v0 disabled default.
pub(crate) fn note_ready_state(
    element: &JsObject,
    ready_state: u8,
    context: &mut Context,
) -> JsResult<()> {
    if ready_state > READY_STATE_ERROR {
        return Err(type_error("the track ready state is out of range"));
    }
    let (_, state) = require_track(
        &JsValue::from(element.clone()),
        "note_track_ready_state",
        context,
    )?;
    state_set(
        &state,
        FIELD_READY_STATE,
        JsValue::from(ready_state as f64),
        context,
    )
}

/// Resolves the `which`-th track element in tree order (the host-feed
/// enumeration — fail closed on an out-of-range index).
pub(crate) fn track_element_at(context: &mut Context, which: usize) -> JsResult<JsObject> {
    track_elements(context)?
        .get(which)
        .cloned()
        .ok_or_else(|| type_error(format!("no track element at index {which}")))
}

/// Every realm `<track>` element in tree order (the host-feed
/// enumeration — the `track_element_at` shape).
pub(crate) fn track_elements(context: &mut Context) -> JsResult<Vec<JsObject>> {
    let body = crate::hydration::realm_body(context, "enumerate track elements")?;
    let mut found = Vec::new();
    collect_track_elements(&body, context, &mut found)?;
    Ok(found)
}

fn collect_track_elements(
    node: &JsObject,
    context: &mut Context,
    found: &mut Vec<JsObject>,
) -> JsResult<()> {
    let state = node_state(node, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Ok(());
    }
    if node
        .get(JsString::from(TRACK_PROPERTY), context)?
        .as_object()
        .is_some()
    {
        found.push(node.clone());
    }
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        if let Some(child) = kids.at(position as i64, context)?.as_object() {
            collect_track_elements(&child, context, found)?;
        }
    }
    Ok(())
}

// --- the host-feed discovery ----------------------------------------------

/// The host-visible discovery pass (the D187 read side): every realm
/// `<track>` element in tree order with its media-pairing record — the
/// captions host-fetch leg reads it to fetch each track's resource and
/// pair the cues with the media element. The media counter mirrors the
/// D172 enumeration order (the pre-order DFS — the which index the
/// `media_load_intents` pass reports). Fail-closed on a malformed hidden
/// state or body/tree (the D56 class).
pub(crate) fn track_intents(context: &mut Context) -> JsResult<Vec<MediaTrackIntent>> {
    let body = crate::hydration::realm_body(context, "enumerate track elements")?;
    let mut found = Vec::new();
    let mut media_counter = 0usize;
    collect_tracks(&body, None, &mut media_counter, context, &mut found)?;
    Ok(found)
}

/// The recursive tree-order collection (the D172 walk shape + the media
/// counter: the media elements increment it in pre-order — the same order
/// the `media_elements` enumeration reports; a track reports its nearest
/// media ancestor's which index, `None` for an orphan track).
fn collect_tracks(
    node: &JsObject,
    current_media_which: Option<usize>,
    media_counter: &mut usize,
    context: &mut Context,
    found: &mut Vec<MediaTrackIntent>,
) -> JsResult<()> {
    let state = node_state(node, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Ok(());
    }
    let own_which = if crate::media::has_media_state(node, context)? {
        let which = *media_counter;
        *media_counter += 1;
        Some(which)
    } else {
        None
    };
    let effective_which = own_which.or(current_media_which);
    if node
        .get(JsString::from(TRACK_PROPERTY), context)?
        .as_object()
        .is_some()
    {
        found.push(read_track_intent(node, current_media_which, context)?);
    }
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        if let Some(child) = kids.at(position as i64, context)?.as_object() {
            collect_tracks(&child, effective_which, media_counter, context, found)?;
        }
    }
    Ok(())
}

/// Reads one track element's intent record: the hidden state's fields +
/// the media-pairing index. Fail-closed on a tampered hidden field (the
/// D56 class).
fn read_track_intent(
    element: &JsObject,
    media_which: Option<usize>,
    context: &mut Context,
) -> JsResult<MediaTrackIntent> {
    let value = element.get(JsString::from(TRACK_PROPERTY), context)?;
    let state = value
        .as_object()
        .ok_or_else(|| type_error("the track element's hidden state is malformed"))?;
    Ok(MediaTrackIntent {
        media_which,
        kind: get_optional_string(&state, FIELD_KIND, context)?,
        src: get_optional_string(&state, FIELD_SRC, context)?,
        label: get_optional_string(&state, FIELD_LABEL, context)?,
        srclang: get_optional_string(&state, FIELD_SRCLANG, context)?,
        default: get_bool(&state, FIELD_DEFAULT, context)?,
    })
}

#[cfg(test)]
mod tests {
    use super::MediaTrackIntent;
    use crate::{JsEngine, ScriptValue};
    use rowser_dom::parse;

    /// Evaluates `source` on the engine, expecting a [`ScriptValue`].
    fn eval(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(source)
            .unwrap_or_else(|error| panic!("valid source expected: {error:?}"))
    }

    /// Builds an engine hydrated from `html`.
    fn hydrate(html: &str) -> JsEngine {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&parse(html)).expect("the page hydrates");
        engine
    }

    #[test]
    fn should_attach_the_track_surface_to_track_elements_only() {
        let mut engine = hydrate(
            "<video id=\"v\"><track id=\"t\" src=\"c.vtt\"></track></video>\
             <div id=\"d\"></div>",
        );
        assert_eq!(
            eval(
                &mut engine,
                "var t = document.getElementById('t'); \
                 var d = document.getElementById('d'); \
                 var v = document.getElementById('v'); \
                 (typeof t.src) + ',' + (typeof t.kind) + ',' \
                 + (typeof t.srclang) + ',' + (typeof t.label) + ',' \
                 + (typeof t.default) + ',' + (typeof t.play) + ',' \
                 + (typeof d.src) + ',' \
                 + (t.__rowser_script_track !== undefined) + ',' \
                 + (v.__rowser_script_track !== undefined) + ',' \
                 + (d.__rowser_script_track !== undefined)"
            ),
            ScriptValue::String(
                "string,string,string,string,boolean,undefined,undefined,\
                 true,false,false"
                    .to_owned()
            ),
            "the track surface rides `<track>` only — the hidden state + \
             the accessors stay off every foreign element, and the media \
             surface never rides a track element"
        );
    }

    #[test]
    fn should_seed_the_track_state_from_the_attributes_when_hydrated() {
        let mut engine = hydrate(
            "<video id=\"v\"><track id=\"t\" src=\"caps.vtt\" \
             kind=\"subtitles\" srclang=\"en\" label=\"English\" \
             default></track></video>",
        );
        assert_eq!(
            eval(
                &mut engine,
                "var t = document.getElementById('t'); \
                 t.src + '|' + t.kind + '|' + t.srclang + '|' + t.label \
                 + '|' + t.default"
            ),
            ScriptValue::String("caps.vtt|subtitles|en|English|true".to_owned()),
            "the state-relevant attributes seed the track state at \
             hydration (the D172 page-load shape — the `default` attribute \
             rides presence per the HTML boolean convention)"
        );
    }

    #[test]
    fn should_read_the_empty_defaults_when_the_attributes_are_absent() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\"></track></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var t = document.getElementById('t'); \
                 '[' + t.src + ',' + t.kind + ',' + t.srclang + ',' \
                 + t.label + ',' + t.default + ']'"
            ),
            ScriptValue::String("[,,,,false]".to_owned()),
            "the unset string attributes read as the empty string (the \
             spec's IDL shape — the content attribute reflects) and the \
             unset `default` reads false"
        );
    }

    #[test]
    fn should_pair_track_intents_with_their_media_parent_which() {
        let mut engine = hydrate(
            "<video id=\"v\"><track id=\"t1\" src=\"a.vtt\" \
             kind=\"subtitles\"></track><track id=\"t2\" src=\"b.vtt\">\
             </track></video><audio id=\"a\"><track id=\"t3\" \
             kind=\"captions\" srclang=\"de\" label=\"Deutsch\" \
             default></track></audio>",
        );
        let intents = engine
            .media_track_intents()
            .expect("the discovery pass rides");
        assert_eq!(
            intents,
            vec![
                MediaTrackIntent {
                    media_which: Some(0),
                    kind: Some("subtitles".to_owned()),
                    src: Some("a.vtt".to_owned()),
                    label: None,
                    srclang: None,
                    default: false,
                },
                MediaTrackIntent {
                    media_which: Some(0),
                    kind: None,
                    src: Some("b.vtt".to_owned()),
                    label: None,
                    srclang: None,
                    default: false,
                },
                MediaTrackIntent {
                    media_which: Some(1),
                    kind: Some("captions".to_owned()),
                    src: None,
                    label: Some("Deutsch".to_owned()),
                    srclang: Some("de".to_owned()),
                    default: true,
                },
            ],
            "the discovery pass is the tree-order DFS pairing each track \
             with its nearest media ancestor's which-th index (the D172 \
             enumeration the host wiring leg's load pass pairs against)"
        );
    }

    #[test]
    fn should_report_an_orphan_track_without_a_media_which() {
        let mut engine = hydrate("<div id=\"d\"><track id=\"t\" src=\"x.vtt\"></track></div>");
        let intents = engine
            .media_track_intents()
            .expect("the discovery pass rides");
        assert_eq!(
            intents,
            vec![MediaTrackIntent {
                media_which: None,
                kind: None,
                src: Some("x.vtt".to_owned()),
                label: None,
                srclang: None,
                default: false,
            }],
            "a `<track>` with no media ancestor reports honestly (the D26 \
             posture — the host leg ignores the record; it never rides a \
             fabricated pairing)"
        );
    }

    #[test]
    fn should_expose_a_stable_text_track_surface_with_its_initial_ready_state() {
        let mut engine = hydrate(
            "<video id=\"v\"><track id=\"t\" src=\"caps.vtt\" \
             kind=\"subtitles\" srclang=\"en\" label=\"English\"></track></video>",
        );
        assert_eq!(
            eval(
                &mut engine,
                "var t = document.getElementById('t'); var track = t.track; \
                 [typeof track, track === t.track, track.readyState, \
                 track.mode, track.label, track.kind, track.srclang].join(',')"
            ),
            ScriptValue::String("object,true,0,disabled,English,subtitles,en".to_owned()),
            "the `track` property rides a stable TextTrack object whose \
             initial readyState is NOT_LOADED (0) and whose mode is the \
             v0 disabled default"
        );
    }

    #[test]
    fn should_feed_the_track_ready_state_from_the_host() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\"></track></video>");
        engine
            .media_note_track_ready(0, 2)
            .expect("the loaded ready state feeds");
        assert_eq!(
            eval(&mut engine, "document.getElementById('t').track.readyState"),
            ScriptValue::Number(2.0),
            "the host feed writes the track's ready state through the \
             TextTrack surface"
        );
        assert!(
            engine.media_note_track_ready(0, 4).is_err(),
            "an out-of-range ready state fails closed (the D56 class)"
        );
        assert!(
            engine.media_note_track_ready(1, 2).is_err(),
            "an out-of-range track index fails closed"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_track_state() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\" src=\"a.vtt\"></track></video>");
        eval(
            &mut engine,
            "document.getElementById('t').__rowser_script_track.src = 42;",
        );
        assert!(
            engine.media_track_intents().is_err(),
            "a tampered hidden field fails closed on the discovery read \
             (the D56 class)"
        );
        assert!(
            engine.evaluate("document.getElementById('t').src").is_err(),
            "the accessor fails closed on a tampered hidden field too \
             (the D56 class — the receiver gate reads the state)"
        );
    }
}
