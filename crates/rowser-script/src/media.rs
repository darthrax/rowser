//! The realm-side `HTMLMediaElement` surface v0 (leg 164 — the Phase 5
//! realm-surface leg, D172): the JS-observable `<audio>`/`<video>` element
//! surface the D167 state spine describes at the binding layer.
//!
//! The shape follows the D56/D57/D58 hidden-state discipline and the
//! D76 XHR / D100 WebSocket instance postures: a media element carries a
//! hidden media-state object (primitive fields — the posture, the time,
//! the volume/mute/loop/rate/autoplay surface, the `src`, and the event
//! queue); the surface (the `src`/`currentTime`/`duration`/`paused`/
//! `volume`/`muted`/`loop`/`playbackRate`/`autoplay` accessors + the
//! `play`/`pause`/`load` methods) rides `<audio>`/`<video>` only; the
//! D167 `MediaElement` semantics mirror onto the hidden fields (the
//! spine is the reference — the realm mirror keeps the binding layer
//! free of a Rust-state registry the shims cannot reach).
//!
//! The state-relevant attributes (`src`, `autoplay`, `loop`, `muted`)
//! seed the element state at hydration (the page-load shape — the HTML
//! boolean convention rides presence); the `src` seed rides the D167
//! load shape (`loadstart` queues, the posture enters loading).
//!
//! The events (the D167 vocabulary — `loadstart`/`loadedmetadata`/
//! `play`/`pause`/`seeked`/`timeupdate`/`ended`) queue on the element and
//! drain at every state-changing interaction (the D74/D75 drain
//! precedent); the dispatch rides the D57/D61 event model (the events
//! bubble — the HTML spec shape; the D115 host-originated per-listener
//! drain). The host-feed seams ([`note_metadata`] / [`advance_time`] —
//! the D167 `note_metadata`/`advance_time` mirrors over the tree-order
//! enumeration) are the bridge the decoder/output wiring leg drives.
//! The display-read seam ([`MediaDisplayState`] / `JsEngine::
//! media_display_states` — the D177 controls-rendering read side) rides
//! the D60 parser-id token (the element-map shape — stable across DOM
//! mutations) for the app-side controls rendering leg.
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D172.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue,
    object::{ObjectInitializer, builtins::JsArray, builtins::JsFunction},
    property::Attribute,
};

use crate::dom::{
    KIND_ELEMENT, native_function, node_state, state_attrs, state_kids, state_kind, type_error,
};
use crate::events::{self, DispatchDrain};

/// The hidden property on a media element carrying its media state (the
/// D56 hidden-state discipline — page script could inspect or tamper
/// with it; the v0 realm has no isolation beyond the seam).
const MEDIA_PROPERTY: &str = "__rowser_script_media";

// The hidden media-state fields (primitives + the event queue).
const FIELD_KIND: &str = "kind";
const FIELD_SRC: &str = "src";
const FIELD_STATE: &str = "state";
const FIELD_CURRENT_TIME: &str = "current_time";
const FIELD_DURATION: &str = "duration";
const FIELD_VOLUME: &str = "volume";
const FIELD_MUTED: &str = "muted";
const FIELD_LOOPING: &str = "looping";
const FIELD_PLAYBACK_RATE: &str = "playback_rate";
const FIELD_AUTOPLAY: &str = "autoplay";
const FIELD_EVENTS: &str = "events";

// The posture tokens (the D167 `PlaybackState` vocabulary as strings).
const STATE_UNLOADED: &str = "unloaded";
const STATE_LOADING: &str = "loading";
const STATE_PAUSED: &str = "paused";
const STATE_PLAYING: &str = "playing";
const STATE_ENDED: &str = "ended";

// The event names (the D167 vocabulary — the browser event names).
const EVENT_LOADSTART: &str = "loadstart";
const EVENT_LOADEDMETADATA: &str = "loadedmetadata";
const EVENT_PLAY: &str = "play";
const EVENT_PAUSE: &str = "pause";
const EVENT_SEEKED: &str = "seeked";
const EVENT_TIMEUPDATE: &str = "timeupdate";
const EVENT_ENDED: &str = "ended";

/// The host-visible discovery record for one realm media element (the
/// D172 load-intent discovery seam — the host wiring leg's read side):
/// plain primitives only — no media-crate type crosses the realm boundary
/// (the D56 hidden-state discipline's corollary — the host legs decode
/// the tokens at their wiring).
// The PartialEq-only derive: the playback primitives carry f64 (the
// D186/D191 Eq-reshape precedent — f64 never implements Eq).
#[derive(Debug, Clone, PartialEq)]
pub struct MediaLoadIntent {
    /// The element's tree-order index (the D172 feed seams' which-th key).
    pub which: usize,
    /// The element kind token (`"audio"`/`"video"` — the D167 vocabulary).
    pub kind: String,
    /// The source as set (`None` — the element never carried one).
    pub src: Option<String>,
    /// The posture token (the D167 vocabulary: unloaded/loading/paused/
    /// playing/ended — the host reads it to find the pending loads and
    /// the playing postures).
    pub state: String,
    /// The element's current position in seconds (the D167 mirror — the
    /// output seat's position read; a tampered non-number fails closed
    /// through the `get_number` reader's taxonomy).
    pub current_time: f64,
    /// The element's volume in `[0, 1]` (the D167 mirror — the output
    /// seat's gain read; the realm's setter gates the range, a tampered
    /// non-number fails closed).
    pub volume: f64,
    /// Whether the element reads as muted (the D167 mirror — the output
    /// seat's silence gate; a tampered non-boolean fails closed).
    pub muted: bool,
    /// The element's playback rate (the D167 mirror — the output seat
    /// gates its push on the normal rate; a tampered non-number fails
    /// closed).
    pub playback_rate: f64,
}

/// Whether a tag names a media element (`<audio>`/`<video>` — the
/// case-insensitive comparison; the parser's lowercased contract rides,
/// and the hand-built document's verbatim names align).
pub(crate) fn is_media_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("audio") || tag.eq_ignore_ascii_case("video")
}

/// Whether an element carries the hidden media state (the D187 track
/// discovery walk pairs `<track>` elements with their nearest media
/// ancestor through it — the D56 hidden-state discipline).
pub(crate) fn has_media_state(element: &JsObject, context: &mut Context) -> JsResult<bool> {
    Ok(element
        .get(JsString::from(MEDIA_PROPERTY), context)?
        .as_object()
        .is_some())
}

/// The element's hidden `currentTime` (the D191 realm-feed companion —
/// the track module's `activeCues` recompute reads it through the
/// ancestor-chain pairing). Fail-closed on a missing or tampered media
/// state (the D56 class).
pub(crate) fn hidden_current_time(element: &JsObject, context: &mut Context) -> JsResult<f64> {
    let value = element.get(JsString::from(MEDIA_PROPERTY), context)?;
    let state = value
        .as_object()
        .ok_or_else(|| type_error("the media element carries no media state"))?;
    get_number(&state, FIELD_CURRENT_TIME, context)
}

/// The media kind token for a tag (the D167 `MediaKind` shape — the host
/// legs read it to pick the element kind).
fn kind_of_tag(tag: &str) -> &'static str {
    if tag.eq_ignore_ascii_case("audio") {
        "audio"
    } else {
        "video"
    }
}

/// Initializes one media element's hidden state: the default posture
/// (unloaded, paused-at-zero, full volume, normal rate) + the empty
/// event queue. The hydration seed and the surface shims ride it.
pub(crate) fn init_state(element: &JsObject, tag: &str, context: &mut Context) -> JsResult<()> {
    let events = JsArray::new(context)?;
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from(FIELD_KIND),
            JsString::from(kind_of_tag(tag)),
            Attribute::all(),
        )
        .property(JsString::from(FIELD_SRC), JsValue::null(), Attribute::all())
        .property(
            JsString::from(FIELD_STATE),
            JsString::from(STATE_UNLOADED),
            Attribute::all(),
        )
        .property(JsString::from(FIELD_CURRENT_TIME), 0.0, Attribute::all())
        .property(
            JsString::from(FIELD_DURATION),
            JsValue::null(),
            Attribute::all(),
        )
        .property(JsString::from(FIELD_VOLUME), 1.0, Attribute::all())
        .property(JsString::from(FIELD_MUTED), false, Attribute::all())
        .property(JsString::from(FIELD_LOOPING), false, Attribute::all())
        .property(JsString::from(FIELD_PLAYBACK_RATE), 1.0, Attribute::all())
        .property(JsString::from(FIELD_AUTOPLAY), false, Attribute::all())
        .property(
            JsString::from(FIELD_EVENTS),
            JsObject::from(events),
            Attribute::all(),
        )
        .build();
    element
        .set(JsString::from(MEDIA_PROPERTY), state, true, context)
        .map(|_| ())
}

/// The pre-built media surface handles (built per media element — the
/// shims carry no captured state; the receiver gate reads the hidden
/// state at call time, the D56/D76 posture).
pub(crate) struct MediaSurface {
    play: JsFunction,
    pause: JsFunction,
    load: JsFunction,
    src_get: JsFunction,
    src_set: JsFunction,
    current_time_get: JsFunction,
    current_time_set: JsFunction,
    duration_get: JsFunction,
    paused_get: JsFunction,
    volume_get: JsFunction,
    volume_set: JsFunction,
    muted_get: JsFunction,
    muted_set: JsFunction,
    loop_get: JsFunction,
    loop_set: JsFunction,
    playback_rate_get: JsFunction,
    playback_rate_set: JsFunction,
    autoplay_get: JsFunction,
    autoplay_set: JsFunction,
}

/// Builds the media surface's function handles (the `build_element`
/// precedent: every function is built before the initializer borrows the
/// context).
pub(crate) fn build_surface(context: &mut Context) -> JsResult<MediaSurface> {
    Ok(MediaSurface {
        play: native_function(context, "play", play_shim),
        pause: native_function(context, "pause", pause_shim),
        load: native_function(context, "load", load_shim),
        src_get: native_function(context, "src", src_get_shim),
        src_set: native_function(context, "src", src_set_shim),
        current_time_get: native_function(context, "currentTime", current_time_get_shim),
        current_time_set: native_function(context, "currentTime", current_time_set_shim),
        duration_get: native_function(context, "duration", duration_get_shim),
        paused_get: native_function(context, "paused", paused_get_shim),
        volume_get: native_function(context, "volume", volume_get_shim),
        volume_set: native_function(context, "volume", volume_set_shim),
        muted_get: native_function(context, "muted", muted_get_shim),
        muted_set: native_function(context, "muted", muted_set_shim),
        loop_get: native_function(context, "loop", loop_get_shim),
        loop_set: native_function(context, "loop", loop_set_shim),
        playback_rate_get: native_function(context, "playbackRate", playback_rate_get_shim),
        playback_rate_set: native_function(context, "playbackRate", playback_rate_set_shim),
        autoplay_get: native_function(context, "autoplay", autoplay_get_shim),
        autoplay_set: native_function(context, "autoplay", autoplay_set_shim),
    })
}

/// Attaches the media surface (the accessors + the methods) onto a media
/// element's initializer — the surface rides `<audio>`/`<video>` only.
pub(crate) fn attach_surface(initializer: &mut ObjectInitializer<'_>, surface: MediaSurface) {
    initializer
        .property(JsString::from("play"), surface.play, Attribute::all())
        .property(JsString::from("pause"), surface.pause, Attribute::all())
        .property(JsString::from("load"), surface.load, Attribute::all())
        .accessor(
            JsString::from("src"),
            Some(surface.src_get),
            Some(surface.src_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("currentTime"),
            Some(surface.current_time_get),
            Some(surface.current_time_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("duration"),
            Some(surface.duration_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("paused"),
            Some(surface.paused_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("volume"),
            Some(surface.volume_get),
            Some(surface.volume_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("muted"),
            Some(surface.muted_get),
            Some(surface.muted_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("loop"),
            Some(surface.loop_get),
            Some(surface.loop_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("playbackRate"),
            Some(surface.playback_rate_get),
            Some(surface.playback_rate_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("autoplay"),
            Some(surface.autoplay_get),
            Some(surface.autoplay_set),
            Attribute::all(),
        );
}

/// Seeds one media element's state from its reflected attributes (the
/// hydration page-load shape): the `src` attribute rides the D167 load
/// shape (`loadstart` queues, the posture enters loading); the boolean
/// attributes (`autoplay`/`loop`/`muted`) ride presence (the HTML
/// boolean convention — the value never gates; the recorded v0 shape).
pub(crate) fn seed_attributes(element: &JsObject, context: &mut Context) -> JsResult<()> {
    let (_, state) = require_media(&JsValue::from(element.clone()), "the media seed", context)?;
    let node = node_state(element, context)?;
    let attrs = state_attrs(&node, context)?;

    let src = attrs.get(JsString::from("src"), context)?;
    if let Some(text) = src.as_string() {
        let src = text.to_std_string_lossy();
        apply_set_src(&state, &src, context)?;
    }
    for (attribute, field) in [
        ("autoplay", FIELD_AUTOPLAY),
        ("loop", FIELD_LOOPING),
        ("muted", FIELD_MUTED),
    ] {
        let value = attrs.get(JsString::from(attribute), context)?;
        if !value.is_undefined() {
            state_set(&state, field, JsValue::from(true), context)?;
        }
    }
    Ok(())
}

// --- the hidden-state field helpers --------------------------------------

/// Reads one hidden media-state field (fail-closed on a missing state —
/// the D56 class).
fn state_get(state: &JsObject, field: &str, context: &mut Context) -> JsResult<JsValue> {
    state.get(JsString::from(field), context)
}

/// Writes one hidden media-state field.
fn state_set(state: &JsObject, field: &str, value: JsValue, context: &mut Context) -> JsResult<()> {
    state
        .set(JsString::from(field), value, true, context)
        .map(|_| ())
}

/// The posture token.
fn get_state(state: &JsObject, context: &mut Context) -> JsResult<String> {
    let value = state_get(state, FIELD_STATE, context)?;
    match value.as_string() {
        Some(text) => Ok(text.to_std_string_lossy()),
        None => Err(type_error("the media state's posture is malformed")),
    }
}

/// The `src` field (null — no source yet).
fn get_src(state: &JsObject, context: &mut Context) -> JsResult<Option<String>> {
    let value = state_get(state, FIELD_SRC, context)?;
    if value.is_null() {
        return Ok(None);
    }
    match value.as_string() {
        Some(text) => Ok(Some(text.to_std_string_lossy())),
        None => Err(type_error("the media state's source is malformed")),
    }
}

/// A numeric field (fail-closed on a tampered non-number — the D56
/// class).
fn get_number(state: &JsObject, field: &str, context: &mut Context) -> JsResult<f64> {
    let value = state_get(state, field, context)?;
    if !value.is_number() {
        return Err(type_error("the media state's number is malformed"));
    }
    value.to_number(context)
}

/// The duration field (null — unknown/streaming; a number when known).
fn get_duration(state: &JsObject, context: &mut Context) -> JsResult<Option<f64>> {
    let value = state_get(state, FIELD_DURATION, context)?;
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_number() {
        return Err(type_error("the media state's duration is malformed"));
    }
    Ok(Some(value.to_number(context)?))
}

/// A boolean field (fail-closed on a tampered non-boolean — the D56
/// class).
fn get_bool(state: &JsObject, field: &str, context: &mut Context) -> JsResult<bool> {
    let value = state_get(state, field, context)?;
    if !value.is_boolean() {
        return Err(type_error("the media state's flag is malformed"));
    }
    Ok(value.as_boolean().unwrap_or(false))
}

/// The event queue (fail-closed on a tampered queue — the D56 class).
fn events_array(state: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = state_get(state, FIELD_EVENTS, context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the media event queue is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the media event queue is malformed"))
}

/// Queues one event name (the D167 push shape).
fn push_event(state: &JsObject, name: &str, context: &mut Context) -> JsResult<()> {
    let events = events_array(state, context)?;
    events
        .push(JsValue::from(JsString::from(name)), context)
        .map(|_| ())
}

// --- the D167 semantic mirrors -------------------------------------------

/// The D167 `set_src` load shape: the source rides, the position resets
/// to zero, the duration becomes unknown, the posture enters loading,
/// and `loadstart` queues (a re-set reloads — the browser shape).
fn apply_set_src(state: &JsObject, src: &str, context: &mut Context) -> JsResult<()> {
    state_set(
        state,
        FIELD_SRC,
        JsValue::from(JsString::from(src)),
        context,
    )?;
    state_set(state, FIELD_CURRENT_TIME, JsValue::from(0.0), context)?;
    state_set(state, FIELD_DURATION, JsValue::null(), context)?;
    state_set(
        state,
        FIELD_STATE,
        JsValue::from(JsString::from(STATE_LOADING)),
        context,
    )?;
    push_event(state, EVENT_LOADSTART, context)
}

/// The D167 `play` shape: from paused directly; from ended the position
/// restarts at zero. No-op while unloaded/loading/playing (the
/// play-while-loading intent is a recorded refinement; no duplicate
/// `play` — the browser shape).
fn apply_play(state: &JsObject, context: &mut Context) -> JsResult<()> {
    match get_state(state, context)?.as_str() {
        STATE_PAUSED => {
            state_set(
                state,
                FIELD_STATE,
                JsValue::from(JsString::from(STATE_PLAYING)),
                context,
            )?;
            push_event(state, EVENT_PLAY, context)
        }
        STATE_ENDED => {
            state_set(state, FIELD_CURRENT_TIME, JsValue::from(0.0), context)?;
            state_set(
                state,
                FIELD_STATE,
                JsValue::from(JsString::from(STATE_PLAYING)),
                context,
            )?;
            push_event(state, EVENT_PLAY, context)
        }
        _ => Ok(()),
    }
}

/// The D167 `pause` shape: only from playing (a paused element fires no
/// `pause` — the browser shape).
fn apply_pause(state: &JsObject, context: &mut Context) -> JsResult<()> {
    if get_state(state, context)? == STATE_PLAYING {
        state_set(
            state,
            FIELD_STATE,
            JsValue::from(JsString::from(STATE_PAUSED)),
            context,
        )?;
        push_event(state, EVENT_PAUSE, context)?;
    }
    Ok(())
}

/// The D167 `seek` shape: clamped to `[0, duration]` when the duration
/// is known (an unknown duration clamps at zero only — the streaming
/// shape); a non-finite time is ignored; the unloaded posture ignores
/// the seek; seeking before the end clears the ended posture; `seeked`
/// fires at the clamped position.
fn apply_seek(state: &JsObject, time: f64, context: &mut Context) -> JsResult<()> {
    if !time.is_finite() {
        return Ok(());
    }
    let current = get_state(state, context)?;
    if current == STATE_UNLOADED {
        return Ok(());
    }
    let duration = get_duration(state, context)?;
    let target = match duration {
        Some(duration) => time.clamp(0.0, duration),
        None => time.max(0.0),
    };
    state_set(state, FIELD_CURRENT_TIME, JsValue::from(target), context)?;
    if current == STATE_ENDED {
        let next = match duration {
            Some(duration) if target >= duration => STATE_ENDED,
            _ => STATE_PAUSED,
        };
        state_set(
            state,
            FIELD_STATE,
            JsValue::from(JsString::from(next)),
            context,
        )?;
    }
    push_event(state, EVENT_SEEKED, context)
}

/// The D167 `note_metadata` shape (the host-feed seam): only the loading
/// posture accepts it (fail closed elsewhere); a negative/non-finite
/// duration rides as unknown; `loadedmetadata` fires; autoplay starts
/// playback immediately (the browser shape).
pub(crate) fn note_metadata(
    element: &JsObject,
    duration: Option<f64>,
    context: &mut Context,
) -> JsResult<()> {
    let (element, state) =
        require_media(&JsValue::from(element.clone()), "note_metadata", context)?;
    if get_state(&state, context)? == STATE_LOADING {
        let duration = duration.filter(|d| d.is_finite() && *d >= 0.0);
        state_set(
            &state,
            FIELD_DURATION,
            duration.map_or(JsValue::null(), JsValue::from),
            context,
        )?;
        state_set(
            &state,
            FIELD_STATE,
            JsValue::from(JsString::from(STATE_PAUSED)),
            context,
        )?;
        push_event(&state, EVENT_LOADEDMETADATA, context)?;
        if get_bool(&state, FIELD_AUTOPLAY, context)? {
            apply_play(&state, context)?;
        }
    }
    drain_and_dispatch(&element, &state, context)
}

/// The D167 `advance_time` shape (the host-feed seam): only the playing
/// posture advances; a non-positive/non-finite delta is ignored; the
/// position advances rate-scaled; `timeupdate` fires; the end seam
/// restarts at zero (loop — no `ended`) or enters ended + fires `ended`.
pub(crate) fn advance_time(element: &JsObject, delta: f64, context: &mut Context) -> JsResult<()> {
    let (element, state) = require_media(&JsValue::from(element.clone()), "advance_time", context)?;
    if get_state(&state, context)? == STATE_PLAYING && delta.is_finite() && delta > 0.0 {
        let rate = get_number(&state, FIELD_PLAYBACK_RATE, context)?;
        let current = get_number(&state, FIELD_CURRENT_TIME, context)?;
        let next = current + delta * rate;
        state_set(&state, FIELD_CURRENT_TIME, JsValue::from(next), context)?;
        push_event(&state, EVENT_TIMEUPDATE, context)?;
        if let Some(duration) = get_duration(&state, context)?
            && next >= duration
        {
            if get_bool(&state, FIELD_LOOPING, context)? {
                state_set(&state, FIELD_CURRENT_TIME, JsValue::from(0.0), context)?;
            } else {
                state_set(&state, FIELD_CURRENT_TIME, JsValue::from(duration), context)?;
                state_set(
                    &state,
                    FIELD_STATE,
                    JsValue::from(JsString::from(STATE_ENDED)),
                    context,
                )?;
                push_event(&state, EVENT_ENDED, context)?;
            }
        }
    }
    drain_and_dispatch(&element, &state, context)
}

/// The D178 interaction seam: the controls' play/pause toggle — reads
/// the posture and applies the D172 `play` (from paused/ended — the
/// ended restart rides; the loading/unloaded postures ignore) or
/// `pause` (only from playing) shape. The element's queued events drain
/// after the transition (the D115 host-originated posture).
pub(crate) fn toggle_play(element: &JsObject, context: &mut Context) -> JsResult<()> {
    let (element, state) = require_media(&JsValue::from(element.clone()), "toggle_play", context)?;
    if get_state(&state, context)? == STATE_PLAYING {
        apply_pause(&state, context)?;
    } else {
        apply_play(&state, context)?;
    }
    drain_and_dispatch(&element, &state, context)
}

/// The D178 interaction seam: the controls' seek — the D172 `seek`
/// shape rides verbatim (the clamp + the non-finite/unloaded gates +
/// the ended-clear). The element's queued events drain after the
/// transition (the D115 host-originated posture).
pub(crate) fn seek(element: &JsObject, time: f64, context: &mut Context) -> JsResult<()> {
    let (element, state) = require_media(&JsValue::from(element.clone()), "seek", context)?;
    apply_seek(&state, time, context)?;
    drain_and_dispatch(&element, &state, context)
}

// --- the event delivery ---------------------------------------------------

/// Takes the element's queued events and dispatches each through the
/// D57/D61 event model (the D115 host-originated per-listener drain):
/// the queue is replaced with a fresh empty array first (the detach
/// replacement pattern — a re-entrant push lands on the fresh queue and
/// waits for the next drain). The events bubble (the HTML spec shape);
/// none are cancelable; a throwing listener ends the dispatch and the
/// error propagates to the caller (the D58 `click()` posture).
fn drain_and_dispatch(element: &JsObject, state: &JsObject, context: &mut Context) -> JsResult<()> {
    let events = events_array(state, context)?;
    let length = events.length(context)?;
    let fresh = JsArray::new(context)?;
    state_set(
        state,
        FIELD_EVENTS,
        JsValue::from(JsObject::from(fresh.clone())),
        context,
    )?;
    let pending: Vec<String> = (0..length)
        .map(|position| {
            let value = events.at(position as i64, context)?;
            match value.as_string() {
                Some(text) => Ok(text.to_std_string_lossy()),
                None => Err(type_error("the media event queue is malformed")),
            }
        })
        .collect::<JsResult<_>>()?;
    for name in pending {
        let event = events::make_event(context, name, true, false, false, None)?;
        events::dispatch_event_object(context, element, &event, DispatchDrain::PerListener)?;
    }
    Ok(())
}

// --- the receiver gate ----------------------------------------------------

/// Resolves `this` as a media element: the object + its hidden media
/// state. Fail-closed on a foreign receiver or a detached call (the
/// D56/D76 receiver-gate class).
fn require_media(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, JsObject)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a media element")))?;
    let value = object.get(JsString::from(MEDIA_PROPERTY), context)?;
    let state = value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} requires a media element")))?;
    Ok((object, state))
}

// --- the surface shims ----------------------------------------------------

/// `play()` — the D167 play shape + the event drain.
fn play_shim(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (element, state) = require_media(_this, "play", context)?;
    apply_play(&state, context)?;
    drain_and_dispatch(&element, &state, context)?;
    Ok(JsValue::undefined())
}

/// `pause()` — the D167 pause shape + the event drain.
fn pause_shim(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (element, state) = require_media(_this, "pause", context)?;
    apply_pause(&state, context)?;
    drain_and_dispatch(&element, &state, context)?;
    Ok(JsValue::undefined())
}

/// `load()` — reruns the load shape with the current source (the D167
/// re-set reloads). Without a source: a no-op (the recorded v0 shape).
fn load_shim(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (element, state) = require_media(_this, "load", context)?;
    if let Some(src) = get_src(&state, context)? {
        apply_set_src(&state, &src, context)?;
        drain_and_dispatch(&element, &state, context)?;
    }
    Ok(JsValue::undefined())
}

/// `src` getter — the source as set (null — no source yet).
fn src_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "src", context)?;
    Ok(match get_src(&state, context)? {
        Some(src) => JsValue::from(JsString::from(src)),
        None => JsValue::null(),
    })
}

/// `src` setter — the D167 load shape + the event drain (a non-string
/// fails closed — the D56 class; the Web IDL USVString coercion is a
/// recorded refinement).
fn src_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (element, state) = require_media(this, "src", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_string() {
        return Err(type_error("src expects a string"));
    }
    let src = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    apply_set_src(&state, &src, context)?;
    drain_and_dispatch(&element, &state, context)?;
    Ok(JsValue::undefined())
}

/// `currentTime` getter — the position in seconds.
fn current_time_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "currentTime", context)?;
    Ok(JsValue::from(get_number(
        &state,
        FIELD_CURRENT_TIME,
        context,
    )?))
}

/// `currentTime` setter — the D167 seek shape + the event drain (the
/// numeric argument rides the timers' `to_number` shape; a non-finite
/// value is ignored).
fn current_time_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, state) = require_media(this, "currentTime", context)?;
    let time = args.get_or_undefined(0).to_number(context)?;
    apply_seek(&state, time, context)?;
    drain_and_dispatch(&element, &state, context)?;
    Ok(JsValue::undefined())
}

/// `duration` getter — the duration in seconds, NaN when unknown (the
/// HTML spec shape — streaming/absent metadata).
fn duration_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "duration", context)?;
    Ok(match get_duration(&state, context)? {
        Some(duration) => JsValue::from(duration),
        None => JsValue::from(f64::NAN),
    })
}

/// `paused` getter — true unless the posture is playing (the HTML
/// `paused` shape — the ended posture reads paused).
fn paused_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "paused", context)?;
    Ok(JsValue::from(get_state(&state, context)? != STATE_PLAYING))
}

/// `volume` getter — the volume in `[0, 1]`.
fn volume_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "volume", context)?;
    Ok(JsValue::from(get_number(&state, FIELD_VOLUME, context)?))
}

/// `volume` setter — the D167 gate: clamped to `[0, 1]`, a non-finite
/// value ignored (no `volumechange` in v0 — recorded).
fn volume_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "volume", context)?;
    let volume = args.get_or_undefined(0).to_number(context)?;
    if volume.is_finite() {
        state_set(
            &state,
            FIELD_VOLUME,
            JsValue::from(volume.clamp(0.0, 1.0)),
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// `muted` getter.
fn muted_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "muted", context)?;
    Ok(JsValue::from(get_bool(&state, FIELD_MUTED, context)?))
}

/// `muted` setter — the strict boolean gate (the D57 class — the Web IDL
/// truthy coercion is a recorded refinement).
fn muted_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "muted", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_boolean() {
        return Err(type_error("muted expects a boolean"));
    }
    state_set(&state, FIELD_MUTED, value.clone(), context)?;
    Ok(JsValue::undefined())
}

/// `loop` getter.
fn loop_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "loop", context)?;
    Ok(JsValue::from(get_bool(&state, FIELD_LOOPING, context)?))
}

/// `loop` setter — the strict boolean gate (the D57 class).
fn loop_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "loop", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_boolean() {
        return Err(type_error("loop expects a boolean"));
    }
    state_set(&state, FIELD_LOOPING, value.clone(), context)?;
    Ok(JsValue::undefined())
}

/// `playbackRate` getter.
fn playback_rate_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "playbackRate", context)?;
    Ok(JsValue::from(get_number(
        &state,
        FIELD_PLAYBACK_RATE,
        context,
    )?))
}

/// `playbackRate` setter — the D167 gate: positive and finite only (an
/// invalid rate keeps the previous value; no `ratechange` in v0 —
/// recorded).
fn playback_rate_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "playbackRate", context)?;
    let rate = args.get_or_undefined(0).to_number(context)?;
    if rate.is_finite() && rate > 0.0 {
        state_set(&state, FIELD_PLAYBACK_RATE, JsValue::from(rate), context)?;
    }
    Ok(JsValue::undefined())
}

/// `autoplay` getter.
fn autoplay_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "autoplay", context)?;
    Ok(JsValue::from(get_bool(&state, FIELD_AUTOPLAY, context)?))
}

/// `autoplay` setter — the strict boolean gate (the D57 class). The
/// metadata seam starts playback immediately when set (the D167 shape).
fn autoplay_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, state) = require_media(this, "autoplay", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_boolean() {
        return Err(type_error("autoplay expects a boolean"));
    }
    state_set(&state, FIELD_AUTOPLAY, value.clone(), context)?;
    Ok(JsValue::undefined())
}

// --- the host-feed enumeration ---------------------------------------------

/// The host-visible discovery pass (the D172 gap's read side): every
/// realm media element in tree order with its kind/src/posture record —
/// the host wiring leg reads it to find the pending loads (the loading
/// posture + a present source) and the playing postures (the clock
/// pass). Fail-closed on a malformed hidden state or body/tree (the D56
/// class).
pub(crate) fn load_intents(context: &mut Context) -> JsResult<Vec<MediaLoadIntent>> {
    let elements = media_elements(context)?;
    let mut intents = Vec::with_capacity(elements.len());
    for (which, element) in elements.iter().enumerate() {
        let (_, state) = require_media(
            &JsValue::from(element.clone()),
            "the media load intents",
            context,
        )?;
        let kind = match state_get(&state, FIELD_KIND, context)?.as_string() {
            Some(text) => text.to_std_string_lossy(),
            None => return Err(type_error("the media state's kind is malformed")),
        };
        intents.push(MediaLoadIntent {
            which,
            kind,
            src: get_src(&state, context)?,
            state: get_state(&state, context)?,
            current_time: get_number(&state, FIELD_CURRENT_TIME, context)?,
            volume: get_number(&state, FIELD_VOLUME, context)?,
            muted: get_bool(&state, FIELD_MUTED, context)?,
            playback_rate: get_number(&state, FIELD_PLAYBACK_RATE, context)?,
        });
    }
    Ok(intents)
}

/// The host-visible display record for one realm media element (the D177
/// display-read seam — the controls-rendering read side): the D60 parser
/// id token (the layout/hit identity the windowed UI pairs against) + the
/// posture/time/duration fields the controls render. The read is keyed by
/// the parser id (the D60 element-map token — stable across DOM mutations,
/// unlike the D172 which-th enumeration the feed seams ride).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaDisplayState {
    /// The D60 parser-assigned element id (the identity token).
    pub id: usize,
    /// Whether the element reads as paused (true outside the playing
    /// posture — the HTML `paused` shape).
    pub paused: bool,
    /// The current position in seconds.
    pub current_time: f64,
    /// The duration in seconds (`None` — unknown/streaming).
    pub duration: Option<f64>,
}

/// Reads one element's display state: the hidden media state's posture/
/// position/duration fields (`None` when the element carries no media
/// state — the foreign-element skip). Fail-closed on a tampered hidden
/// field (the D56 class — the `get_*` readers' taxonomy rides).
pub(crate) fn read_display_state(
    element: &JsObject,
    context: &mut Context,
) -> JsResult<Option<(bool, f64, Option<f64>)>> {
    let value = element.get(JsString::from(MEDIA_PROPERTY), context)?;
    let Some(state) = value.as_object() else {
        return Ok(None);
    };
    let posture = get_state(&state, context)?;
    Ok(Some((
        posture != STATE_PLAYING,
        get_number(&state, FIELD_CURRENT_TIME, context)?,
        get_duration(&state, context)?,
    )))
}

/// The realm's media elements in tree order (the document-order DFS over
/// the realm body — the host-feed enumeration the decoder/output wiring
/// leg loops). Fail-closed on a malformed body/tree (the D56 class).
pub(crate) fn media_elements(context: &mut Context) -> JsResult<Vec<JsObject>> {
    let body = crate::hydration::realm_body(context, "enumerate media elements")?;
    let mut found = Vec::new();
    collect_media(&body, context, &mut found)?;
    Ok(found)
}

/// The recursive tree-order collection (elements only — text nodes carry
/// no media state; the kids lists stay in document order).
fn collect_media(
    node: &JsObject,
    context: &mut Context,
    found: &mut Vec<JsObject>,
) -> JsResult<()> {
    let state = node_state(node, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Ok(());
    }
    if node
        .get(JsString::from(MEDIA_PROPERTY), context)?
        .as_object()
        .is_some()
    {
        found.push(node.clone());
    }
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        if let Some(child) = kids.at(position as i64, context)?.as_object() {
            collect_media(&child, context, found)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::MediaLoadIntent;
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
    fn should_attach_the_media_surface_to_audio_and_video_elements_only() {
        let mut engine =
            hydrate("<audio id=\"a\"></audio><video id=\"v\"></video><div id=\"d\"></div>");
        assert_eq!(
            eval(
                &mut engine,
                "(typeof document.getElementById('a').play) + ',' \
                 + (typeof document.getElementById('v').pause) + ',' \
                 + (typeof document.getElementById('d').play) + ',' \
                 + (document.getElementById('d').currentTime === undefined)"
            ),
            ScriptValue::String("function,function,undefined,true".to_owned()),
            "the media surface rides `<audio>`/`<video>` only — a foreign \
             element carries none of it"
        );
    }

    #[test]
    fn should_seed_the_state_from_the_media_attributes_when_hydrated() {
        let mut engine = hydrate("<video id=\"v\" src=\"tone.wav\" autoplay loop muted></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.src + ',' + v.autoplay + ',' + v.loop + ',' + v.muted + ',' \
                 + v.paused + ',' + v.currentTime + ',' + Number.isNaN(v.duration) + ',' \
                 + v.volume + ',' + v.playbackRate"
            ),
            ScriptValue::String("tone.wav,true,true,true,true,0,true,1,1".to_owned()),
            "the state-relevant attributes seed the element state (the src \
             attribute rides the load shape — the posture is loading, so \
             `paused` reads true and the duration reads NaN — unknown)"
        );
    }

    #[test]
    fn should_queue_the_seeded_loadstart_and_deliver_it_on_the_first_interaction() {
        let mut engine = hydrate("<video id=\"v\" src=\"tone.wav\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); var got = ''; \
                 v.addEventListener('loadstart', function () { got = 'loadstart'; }); \
                 v.play(); \
                 got"
            ),
            ScriptValue::String("loadstart".to_owned()),
            "the seeded loadstart waits in the element's queue until the \
             first state-changing interaction drains it (the D74/D75 drain \
             precedent — the hydration-time seed precedes every listener)"
        );
    }

    #[test]
    fn should_fire_loadstart_when_the_src_property_is_set() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); var got = ''; \
                 v.addEventListener('loadstart', function () { got = 'loadstart'; }); \
                 v.src = 'x.wav'; \
                 got + ',' + v.src"
            ),
            ScriptValue::String("loadstart,x.wav".to_owned()),
            "the src setter rides the D167 load shape (the loadstart + the \
             loading posture) at the binding layer"
        );
    }

    #[test]
    fn should_seek_current_time_from_the_loading_posture() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); var got = ''; \
                 v.addEventListener('seeked', function () { got = 'seeked'; }); \
                 v.currentTime = 1.5; \
                 got + ',' + v.currentTime"
            ),
            ScriptValue::String("seeked,1.5".to_owned()),
            "a seek rides the D167 seek shape (only the Unloaded posture \
             ignores it — the loading posture seeks)"
        );
    }

    #[test]
    fn should_ignore_non_finite_and_clamp_negative_seeks_in_the_streaming_shape() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.currentTime = -2; \
                 var first = v.currentTime; \
                 v.currentTime = 'nope'; \
                 first + ',' + v.currentTime"
            ),
            ScriptValue::String("0,0".to_owned()),
            "an unknown duration clamps at zero only and a non-finite value \
             is ignored (the D167 streaming shape)"
        );
    }

    #[test]
    fn should_gate_the_volume_setter() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.volume = 0.5; var a = v.volume; \
                 v.volume = 2; var b = v.volume; \
                 v.volume = -1; var c = v.volume; \
                 v.volume = 'nope'; var d = v.volume; \
                 a + ',' + b + ',' + c + ',' + d"
            ),
            ScriptValue::String("0.5,1,0,0".to_owned()),
            "the volume clamps to [0,1] and a non-finite value is ignored \
             (the D167 gate)"
        );
    }

    #[test]
    fn should_gate_the_playback_rate_setter() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.playbackRate = 2; var a = v.playbackRate; \
                 v.playbackRate = 0; var b = v.playbackRate; \
                 v.playbackRate = -1; var c = v.playbackRate; \
                 a + ',' + b + ',' + c"
            ),
            ScriptValue::String("2,2,2".to_owned()),
            "only a positive finite rate rides — an invalid rate keeps the \
             previous value (the D167 gate)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_boolean_mute_setter() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert!(
            engine
                .evaluate("document.getElementById('v').muted = 'yes'")
                .is_err(),
            "a non-boolean mute value fails closed (the D57 class — the \
             Web IDL truthy coercion is a recorded refinement)"
        );
    }

    #[test]
    fn should_leave_non_media_elements_untouched() {
        let mut engine = hydrate("<div id=\"d\"></div>");
        assert_eq!(
            eval(
                &mut engine,
                "var d = document.getElementById('d'); \
                 (d.play === undefined) + ',' + (d.src === undefined) + ',' \
                 + (d.__rowser_script_media === undefined)"
            ),
            ScriptValue::String("true,true,true".to_owned()),
            "a foreign element carries no media surface and no hidden media \
             state"
        );
    }

    #[test]
    fn should_fail_closed_when_the_surface_is_called_on_a_foreign_receiver() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert!(
            engine
                .evaluate(
                    "var v = document.getElementById('v'); \
                     var play = v.play; \
                     play.call(document.createElement('div'))"
                )
                .is_err(),
            "a detached method on a foreign receiver fails closed (the \
             D56/D76 receiver-gate class)"
        );
    }

    #[test]
    fn should_be_a_noop_when_load_is_called_without_a_source() {
        let mut engine = hydrate("<video id=\"v\"></video>");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.load(); \
                 'noop'"
            ),
            ScriptValue::String("noop".to_owned()),
            "load() without a source is a no-op (the recorded v0 shape — \
             the empty-source load algorithm rides a refinement)"
        );
    }

    // --- the host-feed seams (the D167 mirrors over the realm fields) ------

    /// Hydrates a one-video page and notes its metadata (the shared
    /// posture setup — the loading posture accepts the note).
    fn hydrated_with_metadata(duration: Option<f64>) -> JsEngine {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        engine
            .media_note_metadata(0, duration)
            .expect("the metadata feed rides");
        engine
    }

    #[test]
    fn should_reach_paused_and_fire_loadedmetadata_when_metadata_noted() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "var v = document.getElementById('v'); var got = ''; \
             v.addEventListener('loadedmetadata', function () { got = 'loadedmetadata'; });"
                .trim(),
        );
        engine
            .media_note_metadata(0, Some(3.0))
            .expect("the metadata feed rides");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.paused + ',' + v.duration + ',' + got"
            ),
            ScriptValue::String("true,3,loadedmetadata".to_owned()),
            "the loading posture accepts the metadata note (the D167 shape) \
             and the loadedmetadata event delivers"
        );
    }

    #[test]
    fn should_ignore_a_metadata_note_outside_the_loading_posture() {
        let mut engine = hydrated_with_metadata(Some(3.0));
        engine
            .media_note_metadata(0, Some(9.0))
            .expect("the second note rides as a no-op");
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').duration"),
            ScriptValue::Number(3.0),
            "the paused posture fail-closes a late metadata note (the D167 \
             loading-only gate)"
        );
    }

    #[test]
    fn should_start_playback_when_autoplay_is_set_and_metadata_noted() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\" autoplay></video>");
        engine
            .media_note_metadata(0, Some(2.0))
            .expect("the metadata feed rides");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); v.paused + ',' + v.currentTime"
            ),
            ScriptValue::String("false,0".to_owned()),
            "autoplay starts playback at the metadata seam (the D167 \
             browser shape — `play` rides right after `loadedmetadata`)"
        );
    }

    #[test]
    fn should_drive_play_and_pause_events_after_metadata() {
        let mut engine = hydrated_with_metadata(Some(3.0));
        eval(
            &mut engine,
            "var v = document.getElementById('v'); var plays = 0; var pauses = 0; \
             v.addEventListener('play', function () { plays += 1; }); \
             v.addEventListener('pause', function () { pauses += 1; });"
                .trim(),
        );
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.play(); var a = v.paused; \
                 v.play(); \
                 v.pause(); var b = v.paused; \
                 a + ',' + b + ',' + plays + ',' + pauses"
            ),
            ScriptValue::String("false,true,1,1".to_owned()),
            "the play/pause transitions ride the D167 postures + the events \
             deliver (a second `play` while playing fires no duplicate — \
             the browser shape)"
        );
    }

    #[test]
    fn should_restart_from_zero_when_play_is_called_on_an_ended_element() {
        let mut engine = hydrated_with_metadata(Some(1.0));
        eval(
            &mut engine,
            "var v = document.getElementById('v'); v.play();".trim(),
        );
        engine
            .media_advance_time(0, 1.0)
            .expect("the clock runs to the end");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 v.play(); \
                 v.currentTime + ',' + v.paused"
            ),
            ScriptValue::String("0,false".to_owned()),
            "play() from the ended posture restarts at zero (the D167 \
             browser shape)"
        );
    }

    #[test]
    fn should_fire_timeupdate_and_ended_when_the_clock_runs_past_the_duration() {
        let mut engine = hydrated_with_metadata(Some(1.0));
        eval(
            &mut engine,
            "var v = document.getElementById('v'); var got = ''; \
             v.addEventListener('timeupdate', function () { got += 'timeupdate'; }); \
             v.addEventListener('ended', function () { got += ',ended'; }); \
             v.play();"
                .trim(),
        );
        engine
            .media_advance_time(0, 1.0)
            .expect("the clock runs to the end");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 got + ',' + v.paused + ',' + v.currentTime"
            ),
            ScriptValue::String("timeupdate,ended,true,1".to_owned()),
            "the advance seam fires the timeupdate + the end fires `ended` \
             (the D167 end shape — the position clamps at the duration)"
        );
    }

    #[test]
    fn should_restart_at_zero_without_ended_when_loop_is_set() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\" autoplay loop></video>");
        engine
            .media_note_metadata(0, Some(1.0))
            .expect("the metadata feed rides");
        eval(
            &mut engine,
            "var v = document.getElementById('v'); var got = ''; \
             v.addEventListener('ended', function () { got = 'ended'; });"
                .trim(),
        );
        engine
            .media_advance_time(0, 1.5)
            .expect("the clock runs past the end");
        assert_eq!(
            eval(
                &mut engine,
                "var v = document.getElementById('v'); \
                 got + ',' + v.paused + ',' + v.currentTime"
            ),
            ScriptValue::String(",false,0".to_owned()),
            "the loop posture restarts at zero without `ended` and playback \
             keeps playing (the D167 loop shape — the restart rides zero \
             exactly; the remainder does not carry)"
        );
    }

    #[test]
    fn should_enumerate_media_elements_in_tree_order() {
        let mut engine = hydrate(
            "<div id=\"wrap\"><audio id=\"a\" src=\"a.wav\"></audio></div><video id=\"v\"></video>",
        );
        assert_eq!(
            engine.media_element_count().expect("the count rides"),
            2,
            "the enumeration is the tree-order DFS (the nested audio first)"
        );
        engine
            .media_note_metadata(0, Some(1.0))
            .expect("the first element's metadata rides");
        assert_eq!(
            eval(&mut engine, "document.getElementById('a').duration"),
            ScriptValue::Number(1.0),
            "the feed rides the which-th element in tree order"
        );
        assert!(
            engine.media_note_metadata(2, None).is_err(),
            "an out-of-range index fails closed"
        );
    }

    #[test]
    fn should_ignore_a_non_positive_advance_and_gate_the_rate_scaling() {
        let mut engine = hydrated_with_metadata(Some(10.0));
        eval(
            &mut engine,
            "var v = document.getElementById('v'); \
             v.playbackRate = 2; v.play();"
                .trim(),
        );
        engine
            .media_advance_time(0, -1.0)
            .expect("the non-positive delta rides as a no-op");
        engine
            .media_advance_time(0, 1.0)
            .expect("the advance rides");
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').currentTime"),
            ScriptValue::Number(2.0),
            "the advance is rate-scaled (the D167 shape) and a non-positive \
             delta is ignored"
        );
    }

    // --- the load-intent discovery seam (the D172 gap's read side) -------

    #[test]
    fn should_enumerate_the_media_load_intents_in_tree_order() {
        let mut engine = hydrate(
            "<div id=\"wrap\"><audio id=\"a\" src=\"a.wav\"></audio></div>\
             <video id=\"v\"></video>",
        );
        let intents = engine
            .media_load_intents()
            .expect("the discovery pass rides");
        assert_eq!(
            intents,
            vec![
                MediaLoadIntent {
                    which: 0,
                    kind: "audio".to_owned(),
                    src: Some("a.wav".to_owned()),
                    state: "loading".to_owned(),
                    current_time: 0.0,
                    volume: 1.0,
                    muted: false,
                    playback_rate: 1.0,
                },
                MediaLoadIntent {
                    which: 1,
                    kind: "video".to_owned(),
                    src: None,
                    state: "unloaded".to_owned(),
                    current_time: 0.0,
                    volume: 1.0,
                    muted: false,
                    playback_rate: 1.0,
                },
            ],
            "the discovery pass is the tree-order DFS with the kind/src/\
             posture record + the playback primitives at their defaults \
             (the seeded src rides the loading posture; the source-less \
             element rides the unloaded posture)"
        );
    }

    #[test]
    fn should_report_the_posture_after_a_host_feed_transition() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        engine
            .media_note_metadata(0, Some(3.0))
            .expect("the metadata feed rides");
        let intents = engine.media_load_intents().expect("the discovery rides");
        assert_eq!(
            intents[0].state, "paused",
            "the discovery pass observes the posture transition (the \
             loading posture accepted the metadata note — the D167 shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_hidden_media_state_is_tampered() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "document.getElementById('v').__rowser_script_media.src = 42;",
        );
        assert!(
            engine.media_load_intents().is_err(),
            "a tampered hidden field fails closed (the D56 class — the \
             host reads the record fail-closed)"
        );
    }

    #[test]
    fn should_carry_the_playback_primitives_on_the_load_intents() {
        let mut engine = hydrate("<audio id=\"a\" src=\"a.wav\"></audio>");
        eval(
            &mut engine,
            "var s = document.getElementById('a').__rowser_script_media; \
             s.current_time = 1.5; s.volume = 0.25; s.muted = true; \
             s.playback_rate = 2.0;",
        );
        let intents = engine.media_load_intents().expect("the discovery rides");
        assert_eq!(
            (
                intents[0].current_time,
                intents[0].volume,
                intents[0].muted,
                intents[0].playback_rate
            ),
            (1.5, 0.25, true, 2.0),
            "the discovery pass carries the playback primitives (the \
             output seat's read side — the D56 plain-primitives shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_a_playback_primitive_is_tampered() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "document.getElementById('v').__rowser_script_media.volume = 'x';",
        );
        assert!(
            engine.media_load_intents().is_err(),
            "a tampered numeric primitive fails closed (the D56 class — \
             the get_number reader's taxonomy rides)"
        );
    }

    #[test]
    fn should_read_the_display_state_of_every_hydrated_media_element() {
        // The D177 display-read seam: every hydrated `<audio>`/`<video>`
        // element rides a record (the D60 parser-id token + the posture/
        // time/duration fields); a foreign element rides none.
        let mut engine = hydrate(
            "<div id=\"d\"></div><audio id=\"a\"></audio><video id=\"v\" src=\"t.wav\"></video>",
        );
        let states = engine
            .media_display_states()
            .expect("the display states read");
        assert_eq!(states.len(), 2, "the audio + the video ride records");
        assert!(
            states[0].id < states[1].id,
            "the records ride the D60 parser-id order (document order)"
        );
        assert!(
            states[0].paused && states[1].paused,
            "neither element plays yet (the audio is unloaded, the video \
             is loading — `paused` reads true outside the playing posture)"
        );
        assert_eq!(
            (states[0].current_time, states[0].duration),
            (0.0, None),
            "the unloaded element reads zero position + unknown duration"
        );
        assert_eq!(
            (states[1].current_time, states[1].duration),
            (0.0, None),
            "the loading element reads zero position + unknown duration \
             (the metadata has not fed yet)"
        );
    }

    #[test]
    fn should_observe_the_play_posture_and_duration_after_a_host_feed() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\" autoplay></video>");
        engine
            .media_note_metadata(0, Some(7.5))
            .expect("the metadata feed rides");
        let states = engine
            .media_display_states()
            .expect("the display states read");
        assert_eq!(states.len(), 1);
        assert!(
            !states[0].paused,
            "the autoplay starts playback at the feed (the D167/D172 \
             shape) — the display read observes the playing posture"
        );
        assert_eq!(
            states[0].duration,
            Some(7.5),
            "the fed duration rides the display read"
        );
        engine
            .media_advance_time(0, 2.0)
            .expect("the clock feed rides");
        let states = engine
            .media_display_states()
            .expect("the display states read");
        assert_eq!(
            states[0].current_time, 2.0,
            "the advanced position rides the display read (the controls' \
             progress payload)"
        );
    }

    #[test]
    fn should_fail_closed_when_a_media_state_is_tampered_for_the_display_read() {
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "document.getElementById('v').__rowser_script_media.current_time = 'x';",
        );
        assert!(
            engine.media_display_states().is_err(),
            "a tampered hidden field fails closed on the display read too \
             (the D56 class)"
        );
    }

    #[test]
    fn should_resolve_the_element_map_ids_of_every_media_element_in_tree_order() {
        // The D189 display-leg pairing seam: the tree-order media
        // elements ride their element-map ids (the D60 identity space the
        // display read + the layout/hit identities pair against).
        let mut engine = hydrate(
            "<div id=\"d\"></div><audio id=\"a\"></audio><video id=\"v\" \
             src=\"t.wav\"></video>",
        );
        let ids = engine.media_element_ids().expect("the id seam rides");
        let states = engine
            .media_display_states()
            .expect("the display states read");
        assert_eq!(
            ids.len(),
            2,
            "the audio + the video ride the tree-order id records"
        );
        assert_eq!(
            (ids[0], ids[1]),
            (Some(states[0].id), Some(states[1].id)),
            "the seam resolves the same element-map ids the display read \
             carries (the one identity space — the D60 token)"
        );
        assert!(
            ids[0].is_some() && ids[1].is_some() && ids[0] < ids[1],
            "the ids ride the tree order (the audio precedes the video)"
        );
    }

    #[test]
    fn should_report_none_for_a_media_element_the_element_map_does_not_carry() {
        // The uncommitted realm-created shape: a script-built element
        // joins the element map at the next D83 snapshot commit — until
        // then the seam reports `None` (the honest shape — the host leg
        // fail-closes the pairing rather than fabricating an identity).
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "var built = document.createElement('video'); \
             document.body.appendChild(built);",
        );
        let ids = engine.media_element_ids().expect("the id seam rides");
        assert_eq!(
            ids,
            vec![Some(0), None],
            "the hydrated element resolves its map id; the uncommitted \
             realm-created element reports `None`"
        );
    }

    #[test]
    fn should_fail_closed_when_the_tree_walk_is_tampered_for_the_id_seam() {
        // The seam rides the tree walk's enumeration gate (the D56
        // class): a malformed hidden DOM state fail-closes the walk —
        // the identity resolution never rides a fabricated enumeration.
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "document.getElementById('v').__rowser_script_dom = 42;",
        );
        assert!(
            engine.media_element_ids().is_err(),
            "a tampered hidden DOM state fails closed on the id seam (the \
             tree walk's D56 gate rides)"
        );
    }

    #[test]
    fn should_toggle_playback_through_the_parser_id_interaction_seam() {
        // The D178 interaction seam: the controls' button-zone toggle
        // rides the D172 play/pause shapes (play from paused — the
        // `play` event rides; pause only from playing — the `pause`
        // event rides). The video is the source's first element (the
        // D60 parser id 0 — the no-implicit-wrap contract).
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        engine
            .media_note_metadata(0, Some(10.0))
            .expect("the metadata feed rides");
        eval(
            &mut engine,
            "window.__got = ''; var v = document.getElementById('v'); \
             v.addEventListener('play', function () { window.__got += 'play'; }); \
             v.addEventListener('pause', function () { window.__got += ',pause'; });",
        );
        assert!(
            engine
                .media_toggle_play(0)
                .expect("the toggle rides the parser-id token"),
            "the id names the realm surface"
        );
        assert_eq!(
            eval(&mut engine, "window.__got"),
            ScriptValue::String("play".to_owned()),
            "the paused posture's toggle rides the D172 play shape"
        );
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "the element plays after the first toggle"
        );
        assert!(engine.media_toggle_play(0).expect("the toggle rides"));
        assert_eq!(
            eval(&mut engine, "window.__got"),
            ScriptValue::String("play,pause".to_owned()),
            "the playing posture's toggle rides the D172 pause shape"
        );
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the element reads paused after the second toggle"
        );
    }

    #[test]
    fn should_restart_from_zero_when_the_toggle_plays_an_ended_element() {
        // The D178 toggle rides the D172 ended-restart shape: the ended
        // posture's play restarts at zero (the D167 shape rides the
        // interaction seam).
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        engine
            .media_note_metadata(0, Some(1.0))
            .expect("the metadata feed rides");
        engine
            .media_advance_time(0, 1.0)
            .expect("the clock feed rides the end");
        assert!(engine.media_toggle_play(0).expect("the toggle rides"));
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').currentTime"),
            ScriptValue::Number(0.0),
            "the ended posture's toggle restarts at zero (the D167 shape)"
        );
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "the element plays after the restart"
        );
    }

    #[test]
    fn should_seek_through_the_parser_id_interaction_seam() {
        // The D178 interaction seam: the controls' track seek rides the
        // D172 seek shape (the clamp + the `seeked` event; the
        // non-finite gate ignores).
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        engine
            .media_note_metadata(0, Some(10.0))
            .expect("the metadata feed rides");
        eval(
            &mut engine,
            "window.__got = ''; document.getElementById('v').addEventListener('seeked', \
             function () { window.__got += 'seeked'; });",
        );
        assert!(
            engine
                .media_seek(0, 4.0)
                .expect("the seek rides the parser-id token"),
            "the id names the realm surface"
        );
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').currentTime"),
            ScriptValue::Number(4.0),
            "the position rides the seek"
        );
        assert_eq!(
            eval(&mut engine, "window.__got"),
            ScriptValue::String("seeked".to_owned()),
            "the seeked event delivers"
        );
        engine.media_seek(0, 20.0).expect("the clamp seek rides");
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').currentTime"),
            ScriptValue::Number(10.0),
            "a position past the duration clamps (the D172 shape)"
        );
        engine
            .media_seek(0, f64::NAN)
            .expect("the non-finite seek rides");
        assert_eq!(
            eval(&mut engine, "document.getElementById('v').currentTime"),
            ScriptValue::Number(10.0),
            "a non-finite time is ignored (the D172 gate)"
        );
    }

    #[test]
    fn should_ignore_the_interaction_seams_in_the_unloaded_posture() {
        // The D178 seams ride the D172 posture gates honestly: the
        // unloaded element's toggle is a no-op (the play-while-unloaded
        // intent is a recorded refinement) and its seek is ignored.
        let mut engine = hydrate("<audio id=\"a\"></audio>");
        eval(
            &mut engine,
            "window.__got = ''; document.getElementById('a').addEventListener('play', \
             function () { window.__got += 'play'; });",
        );
        assert!(engine.media_toggle_play(0).expect("the toggle rides"));
        assert!(engine.media_seek(0, 5.0).expect("the seek rides"));
        assert_eq!(
            eval(&mut engine, "window.__got"),
            ScriptValue::String(String::new()),
            "the unloaded posture fires no interaction event"
        );
        assert_eq!(
            eval(&mut engine, "document.getElementById('a').paused"),
            ScriptValue::Boolean(true),
            "the element keeps reading paused"
        );
    }

    #[test]
    fn should_fail_closed_when_the_interaction_seam_names_an_unknown_parser_id() {
        // The D60 token names no realm surface: the seam rides the
        // `dispatch_click` false shape (the host reports + continues —
        // the D26 posture).
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        assert!(
            !engine
                .media_toggle_play(99)
                .expect("the unknown id rides the false shape"),
            "the unknown id names no element"
        );
        assert!(
            !engine
                .media_seek(99, 1.0)
                .expect("the unknown id rides the false shape"),
            "the unknown id names no element"
        );
    }

    #[test]
    fn should_fail_closed_when_the_hidden_media_state_is_tampered_for_the_interaction_seams() {
        // The D56 class rides the interaction seams: a tampered hidden
        // posture field fails the toggle + the seek closed.
        let mut engine = hydrate("<video id=\"v\" src=\"t.wav\"></video>");
        eval(
            &mut engine,
            "document.getElementById('v').__rowser_script_media.state = 42;",
        );
        assert!(
            engine.media_toggle_play(0).is_err(),
            "a tampered hidden posture fails the toggle closed"
        );
        assert!(
            engine.media_seek(0, 1.0).is_err(),
            "a tampered hidden posture fails the seek closed"
        );
    }
}
