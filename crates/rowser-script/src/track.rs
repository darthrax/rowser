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
//! ERROR after a load/parse failure). Leg 183 (D191) landed the cue
//! feed: the `cues`/`activeCues` list surfaces (the stable array shape
//! with the `item` method — the cue objects carry the timing/text/id
//! surface over their own hidden state) + the `note_track_cues`
//! host-feed seam the captions fetch pass drives after a successful
//! parse. Leg 184 (D192) landed the cue-event pass: the `last_active`
//! snapshot field (the change-detection pairing — the feed seam
//! establishes the baseline at feed time, the baseline silence) +
//! [`check_cue_events`] (`JsEngine::media_check_cue_events` — the
//! host-driven pass dispatches `cuechange` at the track element when the
//! active set changes; the WPT `no-cuechange-before-play` posture rides
//! the baseline silence). `activeCues` computes live at access time: the
//! ancestor-chain walk (the D61 shape) resolves the nearest media
//! ancestor's hidden `currentTime` and the half-open `[start, end)`
//! window selection (the D189 display shape) filters the list — an
//! orphan track reports the empty list honestly. The mode selection and
//! the cue styling ride later legs (the D186 recorded map).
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
    Context, JsObject, JsResult, JsString, JsValue,
    object::ObjectInitializer,
    object::builtins::{JsArray, JsFunction},
    property::Attribute,
};

use crate::dom::{
    KIND_ELEMENT, ancestor_chain, native_function, node_state, state_attrs, state_kids, state_kind,
    type_error,
};
use crate::events::{self, DispatchDrain};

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
const FIELD_CUES: &str = "cues";
const FIELD_ACTIVE_CUES: &str = "active_cues";
const FIELD_LAST_ACTIVE: &str = "last_active";
const FIELD_TRACK_ELEMENT: &str = "track_element";

/// The cue-event vocabulary token (the D192 seat — the HTML spec's event
/// name; the dispatch shape rides the D172 media-event vocabulary).
const EVENT_CUECHANGE: &str = "cuechange";

/// The hidden property on a cue object carrying its cue state (the
/// D56 hidden-state discipline — the D187 `TRACK_PROPERTY` shape at the
/// cue layer).
const CUE_PROPERTY: &str = "__rowser_script_cue";

// The hidden cue-state fields (primitives).
const FIELD_CUE_START: &str = "start_time";
const FIELD_CUE_END: &str = "end_time";
const FIELD_CUE_TEXT: &str = "text";
const FIELD_CUE_ID: &str = "cue_id";

/// One cue the host feeds into a realm track's cue list (the D191
/// host-feed seam's payload): plain primitives only — no media-crate
/// type crosses the realm boundary (the D56 hidden-state discipline's
/// corollary — the [`MediaTrackIntent`] shape). The gates ride the
/// D186 parser's range posture (the feed never carries a malformed
/// cue; a direct seam call fails closed on the same bands).
#[derive(Debug, Clone, PartialEq)]
pub struct TrackCueFeed {
    /// The cue start time in seconds (the D186 shape — non-negative,
    /// finite).
    pub start: f64,
    /// The cue end time in seconds (the D186 shape — finite, `>= start`).
    pub end: f64,
    /// The cue text payload (the D186 shape — the lines after the
    /// timing line, joined with `\n`).
    pub text: String,
    /// The optional identifier line (`None` — the identifier never
    /// rode; the realm surface reads the empty string).
    pub id: Option<String>,
}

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
    // The cue lists (the D191 cue feed): the stable arrays carrying the
    // `item` method — built before the initializer borrows the context
    // (the build-before-borrow precedent). The D192 snapshot list rides
    // the same shape (the change-detection pairing — the feed seam
    // establishes the baseline at feed time).
    let cues_list = build_cue_list(context)?;
    let active_list = build_cue_list(context)?;
    let last_active_list = build_cue_list(context)?;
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
        .property(
            JsString::from(FIELD_CUES),
            JsValue::from(cues_list),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_ACTIVE_CUES),
            JsValue::from(active_list),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_LAST_ACTIVE),
            JsValue::from(last_active_list),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_TRACK_ELEMENT),
            JsValue::from(element.clone()),
            Attribute::all(),
        )
        .build();

    // The stable TextTrack object (the D190 realm-surface seat): its
    // accessors read the track state through a hidden back-reference,
    // so `track.track === track.track` holds and the host feed can move
    // the ready state under the same object. The D191 cue feed rides
    // the same object (`cues`/`activeCues`).
    let ready_state_get = native_function(context, "readyState", text_track_ready_state_get_shim);
    let mode_get = native_function(context, "mode", text_track_mode_get_shim);
    let label_get = native_function(context, "label", text_track_label_get_shim);
    let kind_get = native_function(context, "kind", text_track_kind_get_shim);
    let srclang_get = native_function(context, "srclang", text_track_srclang_get_shim);
    let cues_get = native_function(context, "cues", text_track_cues_get_shim);
    let active_cues_get = native_function(context, "activeCues", text_track_active_cues_get_shim);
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
        .accessor(
            JsString::from("cues"),
            Some(cues_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("activeCues"),
            Some(active_cues_get),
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

// --- the D191 cue feed -----------------------------------------------------

/// Builds one cue list (the D191 shape): the stable array carrying the
/// `item(index)` method (the out-of-range/invalid index reads null —
/// the spec's shape).
fn build_cue_list(context: &mut Context) -> JsResult<JsArray> {
    let list = JsArray::new(context)?;
    let item = native_function(context, "item", list_item_shim);
    list.set(JsString::from("item"), JsValue::from(item), true, context)
        .map(|_| ())?;
    Ok(list)
}

/// Resolves a cue list receiver as an array (fail-closed on a foreign
/// or tampered receiver — the D56/D76 class).
fn require_list(this: &JsValue, who: &str) -> JsResult<JsArray> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a cue list")))?;
    JsArray::from_object(object).map_err(|_| type_error(format!("{who} requires a cue list")))
}

/// Resolves one hidden track-state cue list (fail-closed on a tampered
/// non-array — the D56 class).
fn state_cue_list(state: &JsObject, field: &str, context: &mut Context) -> JsResult<JsArray> {
    let value = state_get(state, field, context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the track state's cue list is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the track state's cue list is malformed"))
}

/// Clears one cue list in place (the array's length truncation — the
/// stable identity rides; the D191 rebuild shape).
fn clear_list(list: &JsArray, context: &mut Context) -> JsResult<()> {
    list.set(JsString::from("length"), JsValue::from(0.0), true, context)
        .map(|_| ())
}

/// The `item(index)` method on the cue lists: the index gate reads the
/// spec's out-of-range shape (null — no element); a missing/non-number/
/// non-finite/negative index reads null too (the Web IDL coercion's
/// fractional shape rides a recorded refinement).
fn list_item_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let array = require_list(this, "the cue list `item` method")?;
    let number = match args.first() {
        Some(value) if value.is_number() => value.to_number(context)?,
        _ => return Ok(JsValue::null()),
    };
    if !number.is_finite() || number < 0.0 {
        return Ok(JsValue::null());
    }
    let index = number as usize;
    if index >= array.length(context)? as usize {
        return Ok(JsValue::null());
    }
    array.at(index as i64, context)
}

/// The TextTrack `cues` getter (the D191 cue feed): the stable list
/// array (fail-closed on a tampered non-array — the D56 class).
fn text_track_cues_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `cues` accessor", context)?;
    let value = state_get(&state, FIELD_CUES, context)?;
    state_cue_list(&state, FIELD_CUES, context)?;
    Ok(value)
}

/// The TextTrack `activeCues` getter (the D191 live shape): the stable
/// list array recomputed in place at access time — the nearest media
/// ancestor's position drives the half-open window selection (the D189
/// display shape rides the same window rule), so the surface stays
/// fresh without a per-tick host feed.
fn text_track_active_cues_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_text_track(this, "the TextTrack `activeCues` accessor", context)?;
    let value = state_get(&state, FIELD_ACTIVE_CUES, context)?;
    state_cue_list(&state, FIELD_ACTIVE_CUES, context)?;
    rebuild_active_cues(&state, context)?;
    Ok(value)
}

/// Recomputes the active cue list in place (the D191 live shape): the
/// computed active set (the D192 `compute_active_cues` walk — the D189
/// window rule rides verbatim) filters the list in place — the same cue
/// objects ride (the identity the realm surface pairs against). An
/// orphan track (no media ancestor) clears the list honestly.
/// Fail-closed on a tampered hidden field (the D56 class).
fn rebuild_active_cues(state: &JsObject, context: &mut Context) -> JsResult<()> {
    let active = state_cue_list(state, FIELD_ACTIVE_CUES, context)?;
    let computed = compute_active_cues(state, context)?;
    clear_list(&active, context)?;
    for cue in computed {
        active.push(JsValue::from(cue), context)?;
    }
    Ok(())
}

/// Computes the active cue set (the D191 window rule): the ancestor-chain
/// walk (the D61 shape — the cycle + depth gates ride) resolves the
/// nearest media ancestor's hidden `currentTime`; the half-open
/// `[start, end)` window selection (the D189 display shape — the start
/// boundary inclusive, the end exclusive) filters the full list. The same
/// cue objects ride (the identity the realm surface + the D192 snapshot
/// pair against). An orphan track (no media ancestor) reports the empty
/// set honestly. Fail-closed on a tampered hidden field (the D56 class).
fn compute_active_cues(state: &JsObject, context: &mut Context) -> JsResult<Vec<JsObject>> {
    let position = match nearest_media_time(state, context)? {
        Some(position) => position,
        None => return Ok(Vec::new()),
    };
    let cues = state_cue_list(state, FIELD_CUES, context)?;
    let mut found = Vec::new();
    let length = cues.length(context)?;
    for index in 0..length {
        let item = cues.at(index as i64, context)?;
        let cue = item
            .as_object()
            .ok_or_else(|| type_error("the track state's cue list member is malformed"))?;
        let cue_state_value = cue.get(JsString::from(CUE_PROPERTY), context)?;
        let cue_state = cue_state_value
            .as_object()
            .ok_or_else(|| type_error("the cue's hidden state is malformed"))?;
        let start = get_cue_number(&cue_state, FIELD_CUE_START, context)?;
        let end = get_cue_number(&cue_state, FIELD_CUE_END, context)?;
        if start <= position && position < end {
            found.push(cue);
        }
    }
    Ok(found)
}

/// Writes the active-set snapshot in place (the D192 change-detection
/// pairing): the stable list's length truncation keeps the identity —
/// the feed seam establishes the baseline at feed time (the baseline
/// silence), the check pass moves it on a fire.
fn write_active_snapshot(
    state: &JsObject,
    cues: &[JsObject],
    context: &mut Context,
) -> JsResult<()> {
    let snapshot = state_cue_list(state, FIELD_LAST_ACTIVE, context)?;
    clear_list(&snapshot, context)?;
    for cue in cues {
        snapshot.push(JsValue::from(cue.clone()), context)?;
    }
    Ok(())
}

/// Whether the computed active set matches the snapshot (the D192
/// change detection): the length gate + the element-wise object identity
/// (the GC-handle pointer equality — the D189 `element_id_of` precedent;
/// a distinct object with identical data does not compare equal).
fn same_active_set(
    found: &[JsObject],
    snapshot: &JsArray,
    context: &mut Context,
) -> JsResult<bool> {
    let length = snapshot.length(context)?;
    if length as usize != found.len() {
        return Ok(false);
    }
    for index in 0..length {
        let value = snapshot.at(index as i64, context)?;
        let Some(recorded) = value.as_object() else {
            return Ok(false);
        };
        if !boa_engine::JsObject::equals(&recorded, &found[index as usize]) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The nearest media ancestor's hidden `currentTime` (`None` — an
/// orphan track: no media ancestor carries a position). Fail-closed on
/// a malformed element reference or media state (the D56 class).
fn nearest_media_time(state: &JsObject, context: &mut Context) -> JsResult<Option<f64>> {
    let element_value = state_get(state, FIELD_TRACK_ELEMENT, context)?;
    let element = element_value
        .as_object()
        .ok_or_else(|| type_error("the track state's track element reference is malformed"))?;
    let chain = ancestor_chain(&element, context)?;
    for node in chain.iter().skip(1) {
        if crate::media::has_media_state(node, context)? {
            return Ok(Some(crate::media::hidden_current_time(node, context)?));
        }
    }
    Ok(None)
}

/// A cue-state number field (fail-closed on a tampered non-number —
/// the D56 class).
fn get_cue_number(state: &JsObject, field: &str, context: &mut Context) -> JsResult<f64> {
    let value = state_get(state, field, context)?;
    if !value.is_number() {
        return Err(type_error("the cue state's number is malformed"));
    }
    value.to_number(context)
}

/// Builds one cue object (the D191 feed shape): the hidden cue state
/// (the primitive fields) + the `startTime`/`endTime`/`text`/`id`
/// getter surface riding it through the hidden back-reference (the
/// D56 discipline — the `TextTrack` object's shape at the cue layer).
fn build_cue_object(context: &mut Context, feed: &TrackCueFeed) -> JsResult<JsObject> {
    let cue_state = ObjectInitializer::new(context)
        .property(
            JsString::from(FIELD_CUE_START),
            JsValue::from(feed.start),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_CUE_END),
            JsValue::from(feed.end),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_CUE_TEXT),
            JsString::from(feed.text.as_str()),
            Attribute::all(),
        )
        .property(
            JsString::from(FIELD_CUE_ID),
            JsString::from(feed.id.as_deref().unwrap_or_default()),
            Attribute::all(),
        )
        .build();
    let start_get = native_function(context, "startTime", cue_start_get_shim);
    let end_get = native_function(context, "endTime", cue_end_get_shim);
    let text_get = native_function(context, "text", cue_text_get_shim);
    let id_get = native_function(context, "id", cue_id_get_shim);
    let cue = ObjectInitializer::new(context)
        .accessor(
            JsString::from("startTime"),
            Some(start_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("endTime"),
            Some(end_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("text"),
            Some(text_get),
            None,
            Attribute::all(),
        )
        .accessor(JsString::from("id"), Some(id_get), None, Attribute::all())
        .property(
            JsString::from(CUE_PROPERTY),
            JsValue::from(cue_state),
            Attribute::all(),
        )
        .build();
    Ok(cue)
}

/// Resolves a cue object's hidden state through its back-reference
/// (fail-closed on a foreign or detached receiver — the D56/D76
/// class).
fn require_cue_state(this: &JsValue, who: &str, context: &mut Context) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a cue")))?;
    let value = object.get(JsString::from(CUE_PROPERTY), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} requires a cue")))
}

/// The cue `startTime` getter (the numeric seconds).
fn cue_start_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_cue_state(this, "the cue `startTime` accessor", context)?;
    let value = state_get(&state, FIELD_CUE_START, context)?;
    if !value.is_number() {
        return Err(type_error("the cue state's number is malformed"));
    }
    Ok(value)
}

/// The cue `endTime` getter (the numeric seconds).
fn cue_end_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let state = require_cue_state(this, "the cue `endTime` accessor", context)?;
    let value = state_get(&state, FIELD_CUE_END, context)?;
    if !value.is_number() {
        return Err(type_error("the cue state's number is malformed"));
    }
    Ok(value)
}

/// The cue `text` getter (the payload string).
fn cue_text_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let state = require_cue_state(this, "the cue `text` accessor", context)?;
    let value = state_get(&state, FIELD_CUE_TEXT, context)?;
    match value.as_string() {
        Some(text) => Ok(JsValue::from(JsString::from(text.to_std_string_lossy()))),
        None => Err(type_error("the cue state's text is malformed")),
    }
}

/// The cue `id` getter (the identifier string — the empty string when
/// the identifier never rode — the spec's IDL shape).
fn cue_id_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let state = require_cue_state(this, "the cue `id` accessor", context)?;
    let value = state_get(&state, FIELD_CUE_ID, context)?;
    match value.as_string() {
        Some(text) => Ok(JsValue::from(JsString::from(text.to_std_string_lossy()))),
        None => Err(type_error("the cue state's identifier is malformed")),
    }
}

/// The host-feed seam: writes the track's cue list (the captions fetch
/// pass rides it after a successful parse — the D191 seat). The range
/// gates ride the D186 parser's posture (non-finite times, a negative
/// start, and an inverted range fail closed — the D56 class); the
/// stable list identities ride (the rebuild is in place; the active
/// list clears — the next access recomputes it).
pub(crate) fn note_track_cues(
    element: &JsObject,
    cues: &[TrackCueFeed],
    context: &mut Context,
) -> JsResult<()> {
    for feed in cues {
        if !feed.start.is_finite() || !feed.end.is_finite() {
            return Err(type_error("the cue feed carries a non-finite time"));
        }
        if feed.start < 0.0 {
            return Err(type_error("the cue feed carries a negative start"));
        }
        if feed.end < feed.start {
            return Err(type_error("the cue feed carries an inverted range"));
        }
    }
    let (_, state) = require_track(&JsValue::from(element.clone()), "note_track_cues", context)?;
    let list = state_cue_list(&state, FIELD_CUES, context)?;
    clear_list(&list, context)?;
    for feed in cues {
        let cue = build_cue_object(context, feed)?;
        list.push(cue, context)?;
    }
    let active = state_cue_list(&state, FIELD_ACTIVE_CUES, context)?;
    clear_list(&active, context)?;
    // The D192 baseline silence: the snapshot pairs the next check pass
    // against the feed-time active set — the pre-play posture never fires
    // (the WPT `no-cuechange-before-play` shape — the feed never
    // dispatches; only the check pass does).
    let baseline = compute_active_cues(&state, context)?;
    write_active_snapshot(&state, &baseline, context)
}

/// The host-driven cue-event pass (the D192 realm-feed seat): every
/// realm `<track>` in tree order — recompute the active set at the
/// paired position (the D191 window rule rides verbatim through
/// [`compute_active_cues`]), compare against the last-checked snapshot
/// (the object-identity pairing — the D189 precedent), and on a change
/// move the snapshot + dispatch `cuechange` at the track element (the
/// D57/D61 model — the bubbles token rides the D172 media-event
/// vocabulary shape; the D115 host-originated per-listener drain). The
/// baseline silence rides the feed seam ([`note_track_cues`] establishes
/// the snapshot at feed time — the pre-play posture never fires). The
/// active list stays the D191 lazy shape (the access-time recompute —
/// the listener reads it fresh inside the dispatch). Returns the number
/// of tracks that fired. Fail-closed on a tampered hidden field (the
/// D56 class).
pub(crate) fn check_cue_events(context: &mut Context) -> JsResult<usize> {
    let elements = track_elements(context)?;
    let mut fired = 0;
    for element in elements {
        if check_one_cue_event(&element, context)? {
            fired += 1;
        }
    }
    Ok(fired)
}

/// One track's cue-event check: the active-set comparison + the snapshot
/// move + the `cuechange` dispatch (the [`check_cue_events`] shape —
/// fail-closed on a malformed hidden state, the D56 class).
fn check_one_cue_event(element: &JsObject, context: &mut Context) -> JsResult<bool> {
    let (_, state) = require_track(&JsValue::from(element.clone()), "check_cue_events", context)?;
    let found = compute_active_cues(&state, context)?;
    let snapshot = state_cue_list(&state, FIELD_LAST_ACTIVE, context)?;
    if same_active_set(&found, &snapshot, context)? {
        return Ok(false);
    }
    write_active_snapshot(&state, &found, context)?;
    let event = events::make_event(
        context,
        EVENT_CUECHANGE.to_owned(),
        true,
        false,
        false,
        None,
    )?;
    events::dispatch_event_object(context, element, &event, DispatchDrain::PerListener)?;
    Ok(true)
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
    use super::{MediaTrackIntent, TrackCueFeed};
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

    /// Two sample cues for the feed pins (the D186 fixture shape —
    /// hand-built, FS-free).
    fn sample_cue_feeds() -> Vec<TrackCueFeed> {
        vec![
            TrackCueFeed {
                start: 0.0,
                end: 1.0,
                text: "Hello".to_owned(),
                id: None,
            },
            TrackCueFeed {
                start: 1.0,
                end: 2.5,
                text: "World".to_owned(),
                id: Some("w".to_owned()),
            },
        ]
    }

    #[test]
    fn should_expose_a_stable_empty_cue_list_surface_on_the_text_track() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\" src=\"c.vtt\"></track></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var t = document.getElementById('t'); var c = t.track.cues; \
                 [typeof c, c === t.track.cues, c.length, c.item(0) === null, typeof c.item, \
                 typeof t.track.activeCues, t.track.activeCues === t.track.activeCues, \
                 t.track.activeCues.length].join(',')"
            ),
            ScriptValue::String("object,true,0,true,function,object,true,0".to_owned()),
            "the TextTrack carries the stable `cues`/`activeCues` list surfaces \
             (the array shape with the `item` method) — empty until the host \
             feeds, and `activeCues` reports no cue without a media position"
        );
    }

    #[test]
    fn should_feed_the_cue_list_into_the_realm_from_the_host() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\"></track></video>");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        assert_eq!(
            eval(
                &mut engine,
                "var c = document.getElementById('t').track.cues; \
                 [c.length, c[0].startTime, c[0].endTime, c[0].text, c[0].id, \
                 c.item(0) === c[0], c[1].id, c[1].text].join('|')"
            ),
            ScriptValue::String("2|0|1|Hello||true|w|World".to_owned()),
            "the host feed rebuilds the stable list: the indexed access rides, \
             the cue objects carry the timing/text/id surface (the unset id \
             reads the empty string — the spec's IDL shape), and `item` rides \
             the same objects as the indexed reads"
        );
    }

    #[test]
    fn should_report_the_active_cues_at_the_paired_media_position() {
        let mut engine = hydrate("<video id=\"v\" src=\"v.wav\"><track id=\"t\"></track></video>");
        // The seekable posture: the hydration src seed enters loading;
        // the metadata feed sets the duration + the paused posture (the
        // D172 host-feed shape) — the seek gate reads the position.
        engine
            .media_note_metadata(0, Some(3.0))
            .expect("the metadata feeds");
        engine
            .media_note_track_cues(
                0,
                &[
                    TrackCueFeed {
                        start: 0.0,
                        end: 1.0,
                        text: "a".to_owned(),
                        id: None,
                    },
                    TrackCueFeed {
                        start: 1.0,
                        end: 2.0,
                        text: "b".to_owned(),
                        id: None,
                    },
                    TrackCueFeed {
                        start: 2.0,
                        end: 3.0,
                        text: "c".to_owned(),
                        id: None,
                    },
                ],
            )
            .expect("the cue list feeds");
        let active_at = |engine: &mut JsEngine, time: &str| {
            eval(
                engine,
                &format!(
                    "document.getElementById('v').currentTime = {time}; \
                     var a = document.getElementById('t').track.activeCues; \
                     [a.length, a.length > 0 ? a.item(0).text : '-', \
                     a.length > 0 ? a.item(0) === document.getElementById('t').track.cues.item(1) : false].join('|')"
                ),
            )
        };
        assert_eq!(
            active_at(&mut engine, "0.5"),
            ScriptValue::String("1|a|false".to_owned()),
            "the position inside the first cue window rides that cue"
        );
        assert_eq!(
            active_at(&mut engine, "1.0"),
            ScriptValue::String("1|b|true".to_owned()),
            "the half-open window: the start boundary is inclusive (the D189 \
             shape) and the active list carries the same cue objects as the \
             full list"
        );
        assert_eq!(
            active_at(&mut engine, "3.0"),
            ScriptValue::String("0|-|false".to_owned()),
            "the end boundary is exclusive — past the last window no cue rides"
        );
    }

    #[test]
    fn should_report_an_empty_active_cue_list_for_an_orphan_track() {
        let mut engine = hydrate("<div id=\"d\"><track id=\"t\"></track></div>");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        assert_eq!(
            eval(
                &mut engine,
                "document.getElementById('t').track.activeCues.length"
            ),
            ScriptValue::Number(0.0),
            "an orphan track reports honestly: no media ancestor carries a \
             position, so no cue is active (the D187 D26 posture — the host \
             leg never rides a fabricated pairing)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_cue_feed() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\"></track></video>");
        assert!(
            engine
                .media_note_track_cues(
                    0,
                    &[TrackCueFeed {
                        start: f64::NAN,
                        end: 1.0,
                        text: String::new(),
                        id: None,
                    }]
                )
                .is_err(),
            "a non-finite cue start fails closed (the D56 class)"
        );
        assert!(
            engine
                .media_note_track_cues(
                    0,
                    &[TrackCueFeed {
                        start: -1.0,
                        end: 1.0,
                        text: String::new(),
                        id: None,
                    }]
                )
                .is_err(),
            "a negative cue start fails closed"
        );
        assert!(
            engine
                .media_note_track_cues(
                    0,
                    &[TrackCueFeed {
                        start: 2.0,
                        end: 1.0,
                        text: String::new(),
                        id: None,
                    }]
                )
                .is_err(),
            "an inverted cue range fails closed (the D186 InvertedRange shape)"
        );
        assert!(
            engine
                .media_note_track_cues(1, &sample_cue_feeds())
                .is_err(),
            "an out-of-range track index fails closed"
        );
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        eval(
            &mut engine,
            "document.getElementById('t').__rowser_script_track.cues.item(0).__rowser_script_cue.text = 42;",
        );
        assert!(
            engine
                .evaluate("document.getElementById('t').track.cues.item(0).text")
                .is_err(),
            "a tampered cue hidden field fails closed on the getter (the \
             D56 class)"
        );
        eval(
            &mut engine,
            "document.getElementById('t').__rowser_script_track.cues = 42;",
        );
        assert!(
            engine
                .evaluate("document.getElementById('t').track.cues")
                .is_err(),
            "a tampered cue list field fails closed on the getter too"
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

    // --- the D192 cue-event pass ------------------------------------------

    /// Registers a `cuechange` listener on the track element that counts
    /// the fires + records the event shape (the D57/D61 listener model —
    /// the D172 media-event delivery shape).
    fn arm_cuechange_listener(engine: &mut JsEngine) {
        eval(
            engine,
            "window.__fired = 0; window.__type = ''; window.__target_ok = false; \
             window.__active_text = '-'; \
             document.getElementById('t').addEventListener('cuechange', function (event) { \
                 window.__fired += 1; window.__type = event.type; \
                 window.__target_ok = event.target === document.getElementById('t'); \
                 var a = document.getElementById('t').track.activeCues; \
                 window.__active_text = a.length > 0 ? a.item(0).text : '-'; });",
        );
    }

    /// The fire-shape read after a check pass (the `__fired` counter +
    /// the recorded event shape).
    fn cuechange_record(engine: &mut JsEngine) -> ScriptValue {
        eval(
            engine,
            "[window.__fired, window.__type, window.__target_ok, window.__active_text].join('|')",
        )
    }

    #[test]
    fn should_not_fire_cuechange_while_the_active_set_is_unchanged() {
        let mut engine = hydrate("<video id=\"v\" src=\"v.wav\"><track id=\"t\"></track></video>");
        engine
            .media_note_metadata(0, Some(3.0))
            .expect("the metadata feeds");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        arm_cuechange_listener(&mut engine);
        // The feed-time baseline pairs the next pass against the feed-time
        // active set — the position never moved, so nothing fires (the WPT
        // `no-cuechange-before-play` posture).
        let fired = engine
            .media_check_cue_events()
            .expect("the cue-event pass rides");
        assert_eq!(
            fired, 0,
            "the unchanged active set stays silent — the baseline silence \
             rides the feed seam"
        );
        assert_eq!(
            eval(&mut engine, "window.__fired"),
            ScriptValue::Number(0.0),
            "the listener never fires on the unchanged set"
        );
    }

    #[test]
    fn should_fire_cuechange_at_the_track_element_when_the_active_set_changes() {
        let mut engine = hydrate("<video id=\"v\" src=\"v.wav\"><track id=\"t\"></track></video>");
        engine
            .media_note_metadata(0, Some(3.0))
            .expect("the metadata feeds");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        arm_cuechange_listener(&mut engine);
        // The position crosses the first cue window's end boundary (the
        // D191 seekable posture shape — the currentTime setter rides the
        // D172 seek shape): the active set moves from the first cue to the
        // second.
        eval(
            &mut engine,
            "document.getElementById('v').currentTime = 1.2;",
        );
        let fired = engine
            .media_check_cue_events()
            .expect("the cue-event pass rides");
        assert_eq!(
            fired, 1,
            "the changed active set fires exactly one `cuechange`"
        );
        assert_eq!(
            cuechange_record(&mut engine),
            ScriptValue::String("1|cuechange|true|World".to_owned()),
            "the event rides the D57/D61 model at the track element: the \
             type token + the element target + the fresh `activeCues` \
             inside the listener (the D191 lazy recompute serves it)"
        );
        // A second pass at the unchanged position stays silent (the
        // snapshot moved with the fire).
        let fired = engine
            .media_check_cue_events()
            .expect("the cue-event pass rides");
        assert_eq!(
            fired, 0,
            "the snapshot moved with the fire — the unchanged set stays \
             silent"
        );
    }

    #[test]
    fn should_stay_silent_for_an_orphan_track_on_the_cue_event_pass() {
        let mut engine = hydrate("<div id=\"d\"><track id=\"t\"></track></div>");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        arm_cuechange_listener(&mut engine);
        let fired = engine
            .media_check_cue_events()
            .expect("the cue-event pass rides");
        assert_eq!(
            fired, 0,
            "an orphan track reports honestly: no media ancestor carries a \
             position, the active set stays empty, and nothing fires (the \
             D187 D26 posture extends)"
        );
        assert_eq!(
            eval(&mut engine, "window.__fired"),
            ScriptValue::Number(0.0),
            "the listener never fires for the orphan track"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_active_snapshot() {
        let mut engine = hydrate("<video id=\"v\"><track id=\"t\"></track></video>");
        engine
            .media_note_track_cues(0, &sample_cue_feeds())
            .expect("the cue list feeds");
        eval(
            &mut engine,
            "document.getElementById('t').__rowser_script_track.last_active = 42;",
        );
        assert!(
            engine.media_check_cue_events().is_err(),
            "a tampered snapshot field fails closed on the cue-event pass \
             (the D56 class)"
        );
    }
}
