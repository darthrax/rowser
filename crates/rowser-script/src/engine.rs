//! The vendored-engine seam (docs/decisions.md D3/D13, leg 47 D55): a typed,
//! fail-closed boundary over pure ECMAScript evaluation.
//!
//! `JsEngine` owns one persistent evaluation context (a page's script realm:
//! state declared in one evaluation survives into the next). `evaluate` maps
//! the engine's completion value onto [`ScriptValue`] — the primitives the
//! seam bridges in v0 — and the engine's failures onto [`ScriptError`]
//! (syntax / runtime / engine-gave-up), never panicking. Objects, functions,
//! symbols, and bigints are [`ScriptValue::Opaque`]: object bridging is a
//! later Phase 3 slice (D55 records the refinement).
//!
//! The vendored engine's types never appear in this crate's public API —
//! callers see only the three types above.

use boa_engine::{Context, JsError, JsObject, JsValue, Source};
use rowser_dom::Document;
use std::collections::HashMap;
use std::fmt;

use crate::snapshot::RealmSnapshot;
use crate::{
    dom, events, fetch, headers, history, location, search_params, timers, url, websocket, xhr,
};

/// A persistent JavaScript evaluation realm behind the typed seam (D55).
///
/// One [`JsEngine`] owns one vendored-engine context, so state declared in
/// one [`evaluate`](JsEngine::evaluate) call survives into the next — the
/// page-script-realm semantics the shell needs. The engine is single-
/// threaded by construction (the vendored context is not `Send`/`Sync`):
/// the shell's event loop owns it (a recorded D55 refinement).
#[derive(Debug)]
pub struct JsEngine {
    /// The vendored-engine realm. Crate-visible: the timer bindings (D56)
    /// drive the realm through the seam's typed methods.
    pub(crate) context: Context,
    /// The hydration element map (D60): source element id → realm element,
    /// rebuilt on every hydration (the page-load semantics). The app-side
    /// window click→dispatch wiring resolves a hit run's identity index
    /// through it ([`dispatch_click`](JsEngine::dispatch_click)). Private:
    /// the vendored engine's types never cross the crate API (D55).
    element_map: HashMap<usize, JsObject>,
    /// The pending realm snapshot's element map (D83): captured by
    /// [`document_snapshot`](JsEngine::document_snapshot), installed by
    /// [`commit_realm_snapshot`](JsEngine::commit_realm_snapshot). `None`
    /// when no snapshot is pending a commit. Private: the vendored
    /// engine's types never cross the crate API (D55).
    pending_snapshot_map: Option<HashMap<usize, JsObject>>,
}

impl JsEngine {
    /// Builds the engine with the vendored engine's default realm (builtins,
    /// globals), plus the surfaces the shell drives: the timer globals
    /// `setTimeout`/`clearTimeout` over a hidden realm store and the
    /// host-driven virtual clock (D56), the event-model globals
    /// `Event`/`CustomEvent`/`addEventListener`/
    /// `removeEventListener`/`dispatchEvent` over per-target listener stores
    /// (D57), the DOM-bridge globals `document`/`window` over the
    /// script-side DOM surface (D58 — including the `document.cookie`
    /// accessor, D84), the fetch global `fetch` over a
    /// hidden fetch queue with the typed drain/settle seam (D75 — the
    /// windowed tick bridges it to the net stack's synchronous
    /// `Client::fetch`), and the `XMLHttpRequest` global over the same
    /// queue (D76 — the `open`/`send`/`readyState`/`onload`/`onerror`
    /// surface). Fail-closed: a
    /// construction failure is a [`ScriptError::Engine`], never a panic.
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("document.body.appendChild(document.createTextNode('hi'));")
    ///     .expect("the DOM bridge is installed");
    /// assert_eq!(
    ///     engine
    ///         .evaluate("document.body.textContent")
    ///         .expect("valid source"),
    ///     ScriptValue::String("hi".to_owned()),
    /// );
    /// ```
    pub fn new() -> Result<Self, ScriptError> {
        let mut context = Context::builder()
            .build()
            .map_err(|error| ScriptError::Engine(error.to_string()))?;
        timers::install(&mut context)?;
        events::install(&mut context)?;
        dom::install(&mut context)?;
        fetch::install(&mut context)?;
        xhr::install(&mut context)?;
        headers::install(&mut context)?;
        url::install(&mut context)?;
        search_params::install(&mut context)?;
        history::install(&mut context)?;
        location::install(&mut context)?;
        websocket::install(&mut context)?;
        Ok(Self {
            context,
            element_map: HashMap::new(),
            pending_snapshot_map: None,
        })
    }

    /// Evaluates JavaScript source and maps the completion value onto a
    /// [`ScriptValue`].
    ///
    /// Fail-closed taxonomy ([`ScriptError`]): malformed source is a
    /// [`ScriptError::Syntax`], a thrown value or host-level script failure
    /// is a [`ScriptError::Runtime`], and the engine giving up (stack size,
    /// recursion, loop iterations) is a [`ScriptError::Engine`]. Every error
    /// carries the engine's rendered message.
    ///
    /// v0 evaluates synchronously; scheduled promise jobs do not run here —
    /// they ride [`run_jobs`](JsEngine::run_jobs) and the timer pass (D56).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// let value = engine.evaluate("1 + 1").expect("valid source");
    /// assert_eq!(value, ScriptValue::Number(2.0));
    ///
    /// let error = engine.evaluate("var 1 = 2;").expect_err("malformed");
    /// assert!(matches!(error, rowser_script::ScriptError::Syntax(_)));
    /// ```
    pub fn evaluate(&mut self, source: &str) -> Result<ScriptValue, ScriptError> {
        match self.context.eval(Source::from_bytes(source)) {
            Ok(value) => Ok(to_script_value(&value)),
            Err(error) => Err(classify(&error)),
        }
    }

    /// Runs every pending promise job (microtask) to completion — the
    /// event loop's microtask checkpoint (D56). Fail-closed on a job's own
    /// failure via the [`ScriptError`] taxonomy.
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("var done = 0; Promise.resolve().then(function () { done = 1; });")
    ///     .expect("valid source");
    /// engine.run_jobs().expect("the jobs flush");
    /// assert_eq!(
    ///     engine.evaluate("done").expect("valid source"),
    ///     ScriptValue::Number(1.0)
    /// );
    /// ```
    pub fn run_jobs(&mut self) -> Result<(), ScriptError> {
        self.context.run_jobs().map_err(|error| classify(&error))
    }

    /// Hydrates a parsed `rowser-dom` [`Document`] into the realm (D59):
    /// the page's content becomes visible to page script through the DOM
    /// bridge (D58) — `document.getElementById` finds the hydrated elements,
    /// the hydrated text rides `textContent`, and the hydrated elements are
    /// full event targets.
    ///
    /// The content convention mirrors the layout root (D34): the first
    /// `<body>` element in document order supplies the hydrated content when
    /// the parsed document carries one; otherwise every top-level node lands
    /// under the realm body. Doctype and comment nodes never land (the realm
    /// has no such node kinds in v0 — recorded). Hydration is a page load:
    /// the realm body's existing content is replaced. Fail-closed: a
    /// realm-operation failure is a [`ScriptError::Engine`], never a panic.
    ///
    /// Hydration also rebuilds the element map (D60): source element id →
    /// realm element — the identity seam [`dispatch_click`
    /// (JsEngine::dispatch_click)] resolves through. A re-hydration replaces
    /// the map wholesale (the page-load semantics).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// let document = rowser_dom::parse("<body><p id='greeting'>Hello</p></body>");
    /// engine.hydrate(&document).expect("the page hydrates");
    /// assert_eq!(
    ///     engine
    ///         .evaluate("document.getElementById('greeting').textContent")
    ///         .expect("valid source"),
    ///     ScriptValue::String("Hello".to_owned()),
    /// );
    /// ```
    pub fn hydrate(&mut self, document: &Document) -> Result<(), ScriptError> {
        self.element_map = crate::hydration::hydrate(&mut self.context, document)?;
        Ok(())
    }

    /// Dispatches one `click` event onto the hydrated realm element at the
    /// given source element index (D60): the app-side windowed
    /// click→dispatch wiring (button activation, D43) resolves a hit run's
    /// identity index — the parser-assigned document-order id — through the
    /// hydration element map.
    ///
    /// Returns `Ok(false)` when the index carries no realm surface (a page
    /// that was never hydrated, or an index the current element map does not
    /// carry — a recorded no-op, fail closed rather than guessing). An
    /// element without listeners still dispatches (the event rides, nothing
    /// consumes it). Fail-closed on realm failure via the [`ScriptError`]
    /// taxonomy: a throwing listener is [`ScriptError::Runtime`], a
    /// malformed realm state is [`ScriptError::Engine`].
    ///
    /// The event shape mirrors `element.click()` (D58): type `click`,
    /// bubbles, cancelable. Since D61 the dispatch walks the propagation
    /// path: the click fires at the element, then bubbles (window →
    /// document → body → … order reversed) — window- and body-level
    /// delegation listeners fire for windowed clicks. Listener jobs drain
    /// at the dispatch checkpoint (the D57 event-loop order).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// let document = rowser_dom::parse("<body><button id='b'>AB</button></body>");
    /// engine.hydrate(&document).expect("the page hydrates");
    /// engine
    ///     .evaluate(
    ///         "document.getElementById('b').addEventListener('click', function () { \
    ///          window.__hits = (window.__hits || 0) + 1; })",
    ///     )
    ///     .expect("the registration evaluates");
    /// // The button is the source's second element (body 0, button 1 — D60).
    /// assert!(engine.dispatch_click(1).expect("the dispatch resolves"));
    /// assert_eq!(
    ///     engine.evaluate("window.__hits").expect("valid source"),
    ///     ScriptValue::Number(1.0),
    /// );
    /// ```
    pub fn dispatch_click(&mut self, index: usize) -> Result<bool, ScriptError> {
        let Some(element) = self.element_map.get(&index) else {
            return Ok(false);
        };
        let event = events::make_event(
            &mut self.context,
            "click".to_owned(),
            true,
            true,
            false,
            None,
        )
        .map_err(|error| classify(&error))?;
        // Host-originated (the app's click path — no JS frame is on the
        // stack): the JS stack empties at every listener return, so the
        // jobs drain between listeners (the D115 host shape — the
        // probe-measured browser's real-click drain).
        events::dispatch_event_object(
            &mut self.context,
            element,
            &event,
            events::DispatchDrain::PerListener,
        )
        .map_err(|error| classify(&error))?;
        Ok(true)
    }

    /// Dispatches the page's `load` event at the realm's global object
    /// (the D134 G7 gap — the D131 measured gap map): the app's
    /// page-load step calls this after the script pass, the shape
    /// `testharness.js`'s `on_event(window, 'load', ...)` waits for.
    ///
    /// The event carries the probe-measured browser flags: type `load`,
    /// `bubbles`/`cancelable`/`composed` all false. The dispatch is
    /// host-originated (the app's page-load path — no JS frame is on the
    /// stack), so the jobs drain between listeners (the D115 host shape —
    /// the [`dispatch_click`](JsEngine::dispatch_click) precedent).
    ///
    /// The window's load listeners fire at-target in registration order
    /// (capture and non-capture alike). The target reads the window —
    /// the browser's window-load target reads the document (the
    /// probe-measured divergence, recorded).
    ///
    /// Fail-closed on realm failure via the [`ScriptError`] taxonomy: a
    /// throwing listener is [`ScriptError::Runtime`], a malformed realm
    /// state is [`ScriptError::Engine`]. The caller reports and continues
    /// (the D26 posture — the page survives a throwing load listener).
    pub fn dispatch_page_load(&mut self) -> Result<(), ScriptError> {
        let event = events::make_event(
            &mut self.context,
            "load".to_owned(),
            false,
            false,
            false,
            None,
        )
        .map_err(|error| classify(&error))?;
        let target = self.context.global_object();
        events::dispatch_event_object(
            &mut self.context,
            &target,
            &event,
            events::DispatchDrain::PerListener,
        )
        .map_err(|error| classify(&error))?;
        Ok(())
    }

    /// The host-visible discovery pass over the realm's media elements
    /// (the D172 load-intent discovery seam — the host wiring leg's read
    /// side): every media element in tree order with its kind/src/posture
    /// record + the playback primitives (the position/volume/mute/rate
    /// mirror — the D195 output seat's read side) — the host reads it to
    /// find the pending loads (the loading posture + a present source),
    /// the playing postures (the clock pass), and the output windows (the
    /// playback primitives over the decoded payload). Fail-closed on a
    /// malformed hidden state (the D56 class).
    pub fn media_load_intents(
        &mut self,
    ) -> Result<Vec<crate::media::MediaLoadIntent>, ScriptError> {
        crate::media::load_intents(&mut self.context).map_err(|error| classify(&error))
    }

    /// The track intents of every realm `<track>` element (the D187
    /// discovery seam — the captions host-fetch leg's read side): every
    /// track in tree order with its media-pairing record (the nearest
    /// media ancestor's which-th index in the D172 enumeration — `None`
    /// for an orphan track). Fail-closed on a malformed hidden state
    /// (the D56 class — the `media_load_intents` shape).
    pub fn media_track_intents(
        &mut self,
    ) -> Result<Vec<crate::track::MediaTrackIntent>, ScriptError> {
        crate::track::track_intents(&mut self.context).map_err(|error| classify(&error))
    }

    /// Writes the `which`-th realm `<track>` element's TextTrack ready
    /// state (the D190 host-feed seam — the captions fetch pass feeds
    /// loaded/errored after its synchronous drive). The ready-state
    /// vocabulary is gated by the track module (the D56 class). An
    /// out-of-range index fails closed.
    pub fn media_note_track_ready(
        &mut self,
        which: usize,
        ready_state: u8,
    ) -> Result<(), ScriptError> {
        let element = crate::track::track_element_at(&mut self.context, which)
            .map_err(|error| classify(&error))?;
        crate::track::note_ready_state(&element, ready_state, &mut self.context)
            .map_err(|error| classify(&error))
    }

    /// Writes the `which`-th realm `<track>` element's cue list (the
    /// D191 host-feed seam — the captions fetch pass feeds the parsed
    /// cue list after a successful drive). The range gates ride the
    /// D186 parser's posture (the D56 class); the stable list identities
    /// ride (the rebuild is in place). An out-of-range index fails
    /// closed.
    pub fn media_note_track_cues(
        &mut self,
        which: usize,
        cues: &[crate::track::TrackCueFeed],
    ) -> Result<(), ScriptError> {
        let element = crate::track::track_element_at(&mut self.context, which)
            .map_err(|error| classify(&error))?;
        crate::track::note_track_cues(&element, cues, &mut self.context)
            .map_err(|error| classify(&error))
    }

    /// The host-driven cue-event pass (the D192 realm-feed seat): every
    /// realm `<track>` re-checks its active set against the last-checked
    /// snapshot; a changed set moves the snapshot and dispatches
    /// `cuechange` at the track element (the D57/D61 model — the D115
    /// host-originated posture). The baseline silence rides the D191 feed
    /// seam (the feed establishes the snapshot at feed time — the
    /// pre-play posture never fires). Returns the number of tracks that
    /// fired. Fail-closed on a malformed hidden state (the D56 class).
    pub fn media_check_cue_events(&mut self) -> Result<usize, ScriptError> {
        crate::track::check_cue_events(&mut self.context).map_err(|error| classify(&error))
    }

    /// The number of realm media elements in tree order (the D172
    /// host-feed enumeration — the decoder/output wiring leg loops it to
    /// feed every pending element).
    pub fn media_element_count(&mut self) -> Result<usize, ScriptError> {
        crate::media::media_elements(&mut self.context)
            .map(|elements| elements.len())
            .map_err(|error| classify(&error))
    }

    /// The element-map ids of every realm media element in tree order
    /// (the D189 display-leg pairing seam — the captions display leg's
    /// read side): the D60 element-map token of the which-th media
    /// element — the identity space the display read
    /// ([`media_display_states`](JsEngine::media_display_states)) + the
    /// layout/hit identities pair against. `None` — an element the
    /// element map does not carry (the uncommitted realm-created shape:
    /// a script-built element joins the map at the next D83 snapshot
    /// commit — the honest posture — the host leg fail-closes the
    /// pairing rather than fabricating an identity). Fail-closed on a
    /// malformed tree (the D56 class — the walk's `node_state` gate;
    /// the media-field reads never ride — the identity resolution does
    /// not read the state fields).
    pub fn media_element_ids(&mut self) -> Result<Vec<Option<usize>>, ScriptError> {
        let elements =
            crate::media::media_elements(&mut self.context).map_err(|error| classify(&error))?;
        // The element borrows (from the walk) and the element-map borrow
        // are disjoint fields of the engine (the `media_display_states`
        // shape).
        Ok(elements
            .iter()
            .map(|element| self.element_id_of(element))
            .collect())
    }

    /// The element-map id of one realm element (`None` — the map does
    /// not carry it: the uncommitted realm-created shape). The identity
    /// comparison rides the object identity (the GC-handle pointer
    /// equality — a clone of the same object compares equal; a distinct
    /// object with identical data does not — the boa `equals` shape).
    fn element_id_of(&self, element: &boa_engine::JsObject) -> Option<usize> {
        self.element_map
            .iter()
            .find(|(_, mapped)| boa_engine::JsObject::equals(mapped, element))
            .map(|(id, _)| *id)
    }

    /// Notes the metadata pass for the `which`-th media element (tree
    /// order) — the host-feed seam mirroring the D167 `note_metadata`:
    /// the loading posture only, fail closed elsewhere; a negative or
    /// non-finite duration rides as unknown; autoplay starts playback.
    /// The element's queued events drain after the transition (the D115
    /// host-originated posture). An out-of-range index fails closed.
    pub fn media_note_metadata(
        &mut self,
        which: usize,
        duration: Option<f64>,
    ) -> Result<(), ScriptError> {
        let element = Self::media_element_at(&mut self.context, which)?;
        crate::media::note_metadata(&element, duration, &mut self.context)
            .map_err(|error| classify(&error))
    }

    /// Advances the clock of the `which`-th media element (tree order) by
    /// `delta` seconds — the host-feed seam mirroring the D167
    /// `advance_time`: only the playing posture advances; the advance is
    /// rate-scaled; the end seam restarts at zero (loop) or enters ended.
    /// The element's queued events drain after the transition. An
    /// out-of-range index fails closed.
    pub fn media_advance_time(&mut self, which: usize, delta: f64) -> Result<(), ScriptError> {
        let element = Self::media_element_at(&mut self.context, which)?;
        crate::media::advance_time(&element, delta, &mut self.context)
            .map_err(|error| classify(&error))
    }

    /// Resolves the `which`-th media element in tree order (the host-feed
    /// enumeration — fail closed on an out-of-range index).
    fn media_element_at(context: &mut Context, which: usize) -> Result<JsObject, ScriptError> {
        let elements = crate::media::media_elements(context).map_err(|error| classify(&error))?;
        elements
            .get(which)
            .cloned()
            .ok_or_else(|| ScriptError::Engine(format!("no media element at index {which}")))
    }

    /// The display states of every hydrated media element (the D177
    /// display-read seam — the controls-rendering read side): one record
    /// per `<audio>`/`<video>` element in the D60 element map, in parser-id
    /// (document) order. The records carry the D60 parser-id token the
    /// layout/hit identities pair against — stable across DOM mutations
    /// (the D172 which-th enumeration the feed seams ride is a separate
    /// shape). Fail-closed on a tampered hidden field (the D56 class).
    pub fn media_display_states(
        &mut self,
    ) -> Result<Vec<crate::media::MediaDisplayState>, ScriptError> {
        let mut ids: Vec<usize> = self.element_map.keys().copied().collect();
        ids.sort_unstable();
        let mut states = Vec::new();
        for id in ids {
            // The element borrow (from the map) and the context borrow are
            // disjoint fields of the engine.
            let Some(element) = self.element_map.get(&id) else {
                continue;
            };
            if let Some((paused, current_time, duration)) =
                crate::media::read_display_state(element, &mut self.context)
                    .map_err(|error| classify(&error))?
            {
                states.push(crate::media::MediaDisplayState {
                    id,
                    paused,
                    current_time,
                    duration,
                });
            }
        }
        Ok(states)
    }

    /// Toggles play/pause on the media element at the D60 parser id (the
    /// D178 interaction seam — the controls' button zone rides it):
    /// the D172 play/pause shapes ride verbatim (play from paused/ended
    /// — the ended restart rides; pause only from playing); the
    /// element's queued events drain after the transition (the D115
    /// host-originated posture).
    ///
    /// An id that names no element in the D60 map fails closed `Ok(false)`
    /// — the [`dispatch_click`](JsEngine::dispatch_click) shape (the
    /// host reports + continues — the D26 posture). Fail-closed on a
    /// tampered hidden field via the [`ScriptError`] taxonomy (the D56
    /// class).
    pub fn media_toggle_play(&mut self, id: usize) -> Result<bool, ScriptError> {
        // The element borrow (from the map) and the context borrow are
        // disjoint fields of the engine (the `media_display_states` shape).
        let Some(element) = self.element_map.get(&id) else {
            return Ok(false);
        };
        crate::media::toggle_play(element, &mut self.context).map_err(|error| classify(&error))?;
        Ok(true)
    }

    /// Seeks the media element at the D60 parser id to `time` seconds (the
    /// D178 interaction seam — the controls' track ride it): the D172
    /// seek shape rides verbatim (the clamp + the non-finite/unloaded
    /// gates + the ended-clear); the element's queued events drain after
    /// the transition (the D115 host-originated posture).
    ///
    /// An id that names no element in the D60 map fails closed `Ok(false)`
    /// — the [`dispatch_click`](JsEngine::dispatch_click) shape. Fail-closed
    /// on a tampered hidden field via the [`ScriptError`] taxonomy (the
    /// D56 class).
    pub fn media_seek(&mut self, id: usize, time: f64) -> Result<bool, ScriptError> {
        // The element borrow (from the map) and the context borrow are
        // disjoint fields of the engine (the `media_display_states` shape).
        let Some(element) = self.element_map.get(&id) else {
            return Ok(false);
        };
        crate::media::seek(element, time, &mut self.context).map_err(|error| classify(&error))?;
        Ok(true)
    }

    /// The canonical signature of the realm's current body content (D83):
    /// the equality key the windowed tick's sync step compares against the
    /// baseline the presented layout represents. An unchanged realm keeps
    /// its signature; any realm-body mutation (append, attribute write,
    /// text write, the `classList` surface) moves it. The full snapshot's
    /// document and element map are built and discarded — surface builds
    /// are rare, so the shared walker keeps one implementation.
    /// Fail-closed (the D56–D58 class): a malformed or tampered realm
    /// state is a [`ScriptError::Engine`].
    pub fn realm_signature(&mut self) -> Result<String, ScriptError> {
        crate::snapshot::realm_signature(&mut self.context).map_err(dom::engine_error)
    }

    /// The realm snapshot (D83): the realm body mirrored back into a
    /// layout-ready [`Document`] (the hydration walk's mirror — the
    /// single-`body` content convention, parser-convention ids in document
    /// order) plus the canonical [`RealmSnapshot::signature`]. The element
    /// map (new id → realm element) rides the engine's pending slot until
    /// [`commit_realm_snapshot`](JsEngine::commit_realm_snapshot) installs
    /// it — the vendored engine's types never cross the crate API (D55).
    ///
    /// The snapshot pairs with a re-layout: the snapshot's ids replace the
    /// parser's ids in the presented tree, so the caller re-lays-out from
    /// the snapshot's document before committing the map (the windowed
    /// sync step owns that pairing). Fail-closed like
    /// [`realm_signature`](JsEngine::realm_signature).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .hydrate(&rowser_dom::parse("<body><p>ab</p></body>"))
    ///     .expect("the page hydrates");
    /// let before = engine
    ///     .document_snapshot()
    ///     .expect("the snapshot builds");
    /// engine
    ///     .evaluate("document.body.appendChild(document.createTextNode('c'));")
    ///     .expect("valid source");
    /// let after = engine
    ///     .document_snapshot()
    ///     .expect("the snapshot builds");
    /// assert_ne!(
    ///     before.signature, after.signature,
    ///     "the realm mutation moves the signature"
    /// );
    /// ```
    pub fn document_snapshot(&mut self) -> Result<RealmSnapshot, ScriptError> {
        let (document, map, signature) =
            crate::snapshot::snapshot(&mut self.context).map_err(dom::engine_error)?;
        self.pending_snapshot_map = Some(map);
        Ok(RealmSnapshot {
            document,
            signature,
        })
    }

    /// Installs the element map captured by the most recent
    /// [`document_snapshot`](JsEngine::document_snapshot) (D83): the
    /// snapshot's document-order ids replace the parser's ids as the
    /// identity seam [`dispatch_click`](JsEngine::dispatch_click) resolves
    /// through. Call it only together with a re-layout from the snapshot's
    /// document — the ids only line up once the presented tree carries
    /// them. Fail-closed without a pending snapshot (the pairing is the
    /// caller's contract).
    pub fn commit_realm_snapshot(&mut self) -> Result<(), ScriptError> {
        match self.pending_snapshot_map.take() {
            Some(map) => {
                self.element_map = map;
                Ok(())
            }
            None => Err(ScriptError::Engine(
                "no realm snapshot is pending a commit".to_owned(),
            )),
        }
    }

    /// Runs the page-load script pass over a document (D73): every
    /// inline classic script the gate admits (the `scripts` module's set
    /// — no `nomodule`, a JavaScript-or-absent `type`) evaluates in
    /// document order over the hydrated realm. The convenience shape:
    /// external `src` slots ride [`execute_script_slots`] with the fetch
    /// step's outcome (a bodyless slot is skipped — the D133 G1 shape).
    ///
    /// **Report-and-continue** (the browser posture): each script
    /// evaluates independently; a script's failure — its own
    /// [`ScriptError`] — lands in the [`InlineScriptReport`] and never
    /// fails the page or its siblings. The method is infallible at the
    /// realm level: the collection walks finite, acyclic source data, and
    /// every evaluation outcome is data (the D56–D59 fail-closed class
    /// governs the hydrate step, which this pass follows).
    ///
    /// The v0 ordering is the whole-document approximation: the page
    /// hydrates first, so a script sees every element regardless of its
    /// own position (the parse-time-execution refinement stays recorded).
    /// Promise jobs and timers a script schedules do not run here — they
    /// ride the event-loop tick (leg 66, D74 — the windowed path drives
    /// it: the page-load pass ends with a microtask checkpoint, and the
    /// loop's tick fires the timers against the wall-clock virtual clock).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// let document = rowser_dom::parse("<script>window.__ran = 6 * 7;</script>");
    /// engine.hydrate(&document).expect("the page hydrates");
    /// let report = engine.execute_inline_scripts(&document);
    /// assert_eq!(report.executed, 1);
    /// assert!(report.errors.is_empty());
    /// assert_eq!(
    ///     engine.evaluate("window.__ran").expect("valid source"),
    ///     ScriptValue::Number(42.0),
    /// );
    /// ```
    pub fn execute_inline_scripts(&mut self, document: &Document) -> InlineScriptReport {
        self.execute_script_slots(&crate::scripts::collect_script_slots(document))
    }

    /// Runs the page-load script pass over collected script slots (the
    /// D133 G1 shape): every slot carrying a body — an inline script's
    /// text or a fetched external script's body — evaluates in document
    /// order over the hydrated realm (one realm per page — the
    /// classic-script semantics). A bodyless slot (an external slot
    /// whose fetch failed) is skipped without counting.
    ///
    /// **Report-and-continue** rides unchanged (the D73 posture above):
    /// each body evaluates independently; a failure lands in the
    /// [`InlineScriptReport`] and never fails the page or its siblings.
    pub fn execute_script_slots(
        &mut self,
        slots: &[crate::scripts::ScriptSlot],
    ) -> InlineScriptReport {
        let mut report = InlineScriptReport::default();
        for slot in slots {
            let Some(body) = slot.body.as_deref() else {
                continue;
            };
            match self.context.eval(Source::from_bytes(body)) {
                Ok(_) => report.executed += 1,
                Err(error) => report.errors.push(classify(&error)),
            }
        }
        report
    }
}

/// The outcome of one inline-script pass over a hydrated page (D73).
///
/// Report-and-continue accounting: [`executed`](Self::executed) counts the
/// gated-in scripts that evaluated without failing, and
/// [`errors`](Self::errors) carries each failure in document order — no
/// script's failure ever fails the page or its siblings (the browser
/// posture).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InlineScriptReport {
    /// The gated-in scripts that evaluated without failing.
    pub executed: usize,
    /// The failures in document order, each carrying the engine's
    /// rendered message (the [`ScriptError`] taxonomy).
    pub errors: Vec<ScriptError>,
}

/// The completion value of a JavaScript evaluation at the seam boundary (D55).
///
/// The primitives the v0 seam bridges; everything else (objects, functions,
/// symbols, bigints) is [`ScriptValue::Opaque`] — object bridging is a
/// later Phase 3 slice.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    /// The `undefined` value.
    Undefined,
    /// The `null` value.
    Null,
    /// A `boolean` value.
    Boolean(bool),
    /// A `number` value (including NaN and the infinities).
    Number(f64),
    /// A `string` value, decoded lossily to UTF-8 (unpaired surrogates
    /// replace rather than fail — the seam never errors on decode).
    String(String),
    /// Any value the v0 seam does not bridge (object, function, symbol,
    /// bigint) — recorded D55 refinement.
    Opaque,
}

/// A JavaScript evaluation failure at the seam boundary (D55).
///
/// Three-way, fail-closed: the script never reaches the caller as a panic or
/// a bare engine value. Every variant carries the engine's rendered message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptError {
    /// The source is malformed (a parse/lex failure — `SyntaxError`).
    Syntax(String),
    /// The source ran but threw (an uncaught value or `Error`), or a
    /// host-level script failure occurred.
    Runtime(String),
    /// The engine gave up on the source (stack size, recursion depth, loop
    /// iteration limits — engine errors, not script throws).
    Engine(String),
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) => write!(f, "javascript syntax error: {message}"),
            Self::Runtime(message) => write!(f, "javascript runtime error: {message}"),
            Self::Engine(message) => write!(f, "javascript engine failure: {message}"),
        }
    }
}

impl std::error::Error for ScriptError {}

/// Classifies a vendored-engine error onto the seam taxonomy: parse failures
/// surface as native `SyntaxError`s, the engine's runtime limits surface as
/// engine errors, and everything else (thrown values, `TypeError` & co.) is
/// a runtime failure. Crate-visible: the timer bindings (D56) map their own
/// native failures through it.
pub(crate) fn classify(error: &JsError) -> ScriptError {
    let is_syntax = error.as_native().is_some_and(|native| native.is_syntax());
    if is_syntax {
        ScriptError::Syntax(error.to_string())
    } else if error.as_engine().is_some() {
        ScriptError::Engine(error.to_string())
    } else {
        ScriptError::Runtime(error.to_string())
    }
}

/// Maps a vendored completion value onto the seam's [`ScriptValue`]. The
/// check order follows the value's own type tests — a value is exactly one
/// of the primitive kinds, fail-closed to [`ScriptValue::Opaque`].
fn to_script_value(value: &JsValue) -> ScriptValue {
    if value.is_undefined() {
        ScriptValue::Undefined
    } else if value.is_null() {
        ScriptValue::Null
    } else if value.is_boolean() {
        ScriptValue::Boolean(value.as_boolean().unwrap_or(false))
    } else if value.is_number() {
        ScriptValue::Number(value.as_number().unwrap_or(f64::NAN))
    } else if value.is_string() {
        ScriptValue::String(
            value
                .as_string()
                .map(|text| text.to_std_string_lossy())
                .unwrap_or_default(),
        )
    } else {
        ScriptValue::Opaque
    }
}

#[cfg(test)]
mod tests {
    use super::{JsEngine, ScriptError, ScriptValue, classify};
    use boa_engine::{JsError, RuntimeLimitError};

    /// The error's rendered message — every seam error must carry one.
    fn message(error: &ScriptError) -> String {
        error.to_string()
    }

    #[test]
    fn should_evaluate_arithmetic_when_source_is_an_expression() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine
            .evaluate("1 + 2 * 3")
            .expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Number(7.0));
    }

    #[test]
    fn should_evaluate_string_concatenation_when_source_joins_strings() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine
            .evaluate("'ab' + 'cd'")
            .expect("valid source evaluates");
        assert_eq!(value, ScriptValue::String("abcd".to_owned()));
    }

    #[test]
    fn should_evaluate_function_declaration_and_call_when_source_defines_then_calls() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine
            .evaluate("function double(x) { return x * 2; } double(21)")
            .expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Number(42.0));
    }

    #[test]
    fn should_keep_state_between_evaluations_when_the_engine_is_reused() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let declared = engine
            .evaluate("var x = 40;")
            .expect("valid source evaluates");
        assert_eq!(declared, ScriptValue::Undefined);
        let reused = engine
            .evaluate("x + 2")
            .expect("the declared binding survives");
        assert_eq!(reused, ScriptValue::Number(42.0));
    }

    #[test]
    fn should_return_undefined_when_source_is_empty() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine.evaluate("").expect("empty source evaluates");
        assert_eq!(value, ScriptValue::Undefined);
    }

    #[test]
    fn should_return_boolean_when_source_compares_numbers() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine.evaluate("1 < 2").expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Boolean(true));
    }

    #[test]
    fn should_return_null_when_source_is_null() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine.evaluate("null").expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Null);
    }

    #[test]
    fn should_return_opaque_when_source_is_an_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine
            .evaluate("({ key: 1 })")
            .expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Opaque);
    }

    #[test]
    fn should_count_utf16_code_units_when_source_reads_a_surrogate_pair_length() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let value = engine
            .evaluate("'\u{1F600}'.length")
            .expect("valid source evaluates");
        assert_eq!(value, ScriptValue::Number(2.0));
    }

    #[test]
    fn should_fail_closed_with_a_syntax_error_when_source_is_malformed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("var 1 = 2;")
            .expect_err("malformed source fails closed");
        assert!(
            matches!(error, ScriptError::Syntax(_)),
            "expected a syntax error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_source_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("null.x")
            .expect_err("the thrown value fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }

    #[test]
    fn should_classify_a_runtime_limit_as_an_engine_error_when_the_engine_gives_up() {
        // The engine's runtime limits (stack size, recursion, loop iterations)
        // surface as engine errors, not script throws — the classifier keeps
        // them apart without running the engine to exhaustion.
        let engine_error = JsError::from(RuntimeLimitError::Recursion);
        let classified = classify(&engine_error);
        assert!(
            matches!(classified, ScriptError::Engine(_)),
            "expected an engine error, got {classified:?}"
        );
        assert!(
            !message(&classified).is_empty(),
            "the error carries a message"
        );
    }

    // --- Windowed click→dispatch wiring (leg 52, D60) --------------------------
    //
    // The hydration element map (source element id → realm element) is the
    // app-side mapping from a layout hit identity onto a hydrated realm
    // element: the app dispatches through `dispatch_click(index)` with the
    // hit run's identity index (D60's parser-assigned id).

    #[test]
    fn should_dispatch_a_click_to_the_hydrated_element() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document =
            rowser_dom::parse("<body><button id=\"b\">AB</button><span id=\"s\">AB</span></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "document.getElementById('b').addEventListener('click', function (event) { \
                 window.__button = event.type + ',' + (event.target === this); }); \
                 document.getElementById('s').addEventListener('click', function () { \
                 window.__span = 1; });",
            )
            .expect("the registrations evaluate");
        // The ids follow start-tag order (D60): body 0, button 1, span 2.
        assert!(
            engine
                .dispatch_click(1)
                .expect("the button dispatch resolves"),
            "the hydrated button is found"
        );
        assert!(
            engine
                .dispatch_click(2)
                .expect("the span dispatch resolves"),
            "the hydrated inline element is found"
        );
        assert_eq!(
            engine.evaluate("window.__button").expect("valid source"),
            ScriptValue::String("click,true".to_owned()),
            "the event carries its type and targets the element (this)"
        );
        assert_eq!(
            engine.evaluate("window.__span").expect("valid source"),
            ScriptValue::Number(1.0)
        );
    }

    #[test]
    fn should_report_no_realm_surface_for_an_unknown_index() {
        // Fail-closed no-op: an index the hydration element map does not
        // carry (a page that was never hydrated, or a stale layout) dispatches
        // nothing — recorded (D60). An element without listeners still
        // dispatches (the event rides, nothing consumes it).
        let mut engine = JsEngine::new().expect("the engine builds");
        assert!(
            !engine.dispatch_click(0).expect("the missing index reports"),
            "an unhydrated engine has no element map"
        );
        let document = rowser_dom::parse("<body><button>AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        assert!(
            !engine.dispatch_click(7).expect("the unknown index reports"),
            "only the parsed elements map"
        );
        assert!(
            engine
                .dispatch_click(1)
                .expect("the listener-less button dispatches"),
            "the hydrated button is found even without a listener"
        );
    }

    #[test]
    fn should_fail_closed_when_a_listener_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = rowser_dom::parse("<body><button id=\"b\">AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "document.getElementById('b').addEventListener('click', function () { \
                 throw new TypeError('boom'); });",
            )
            .expect("the registration evaluates");
        let error = engine
            .dispatch_click(1)
            .expect_err("the throwing listener fails the dispatch");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }

    #[test]
    fn should_replace_the_element_map_on_rehydration() {
        // The map is per page load: a second hydration replaces it, so the
        // same index resolves onto the new document's element (D60).
        let mut engine = JsEngine::new().expect("the engine builds");
        let first = rowser_dom::parse("<button id=\"b\">one</button>");
        engine.hydrate(&first).expect("the first page hydrates");
        engine
            .evaluate(
                "document.getElementById('b').addEventListener('click', function () { \
                 window.__first = 1; });",
            )
            .expect("the registration evaluates");
        assert!(
            engine
                .dispatch_click(0)
                .expect("the first dispatch resolves"),
            "the first document's button maps to 0"
        );
        let second = rowser_dom::parse("<button id=\"b\">two</button>");
        engine.hydrate(&second).expect("the second page hydrates");
        engine
            .evaluate(
                "document.getElementById('b').addEventListener('click', function () { \
                 window.__second = 1; });",
            )
            .expect("the registration evaluates");
        // Both documents number their button 0 (start-tag order per parse);
        // the map now points at the second document's element.
        assert!(
            engine
                .dispatch_click(0)
                .expect("the second dispatch resolves"),
            "the index still resolves after re-hydration"
        );
        assert_eq!(
            engine.evaluate("window.__first").expect("valid source"),
            ScriptValue::Number(1.0),
            "the first document's element received its click"
        );
        assert_eq!(
            engine.evaluate("window.__second").expect("valid source"),
            ScriptValue::Number(1.0),
            "the second document's element received its click"
        );
    }

    #[test]
    fn should_deliver_a_windowed_click_to_window_and_body_listeners_by_bubbling() {
        // D61: the click event bubbles — a windowed click on a hydrated
        // element now reaches the delegation surfaces (the window and the
        // body), not just the clicked element's own listeners.
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = rowser_dom::parse("<body><button id=\"b\">AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "window.addEventListener('click', function (e) { \
                 window.__window = (window.__window || 0) + 1; \
                 window.__target = e.target === document.getElementById('b'); }); \
                 document.body.addEventListener('click', function () { \
                 window.__body = (window.__body || 0) + 1; });",
            )
            .expect("the registrations evaluate");
        assert!(
            engine.dispatch_click(1).expect("the dispatch resolves"),
            "the hydrated button is found"
        );
        assert_eq!(
            engine.evaluate("window.__window").expect("valid source"),
            ScriptValue::Number(1.0),
            "the window's listener fired for the bubbled click"
        );
        assert_eq!(
            engine.evaluate("window.__target").expect("valid source"),
            ScriptValue::Boolean(true),
            "the event still carries the clicked element as its target"
        );
        assert_eq!(
            engine.evaluate("window.__body").expect("valid source"),
            ScriptValue::Number(1.0),
            "the body's listener fired on the way to the window"
        );
    }

    #[test]
    fn should_fire_load_listeners_on_the_global_object_when_the_page_load_dispatches() {
        // D134 (G7): the app's page-load step dispatches `load` at the
        // realm's global object (the window) — the shape testharness.js's
        // `on_event(window, 'load', ...)` waits for. The event carries the
        // probe-measured browser flags (bubbles/cancelable/composed all
        // false); the target reads the window (the browser's window-load
        // target reads the document — the recorded divergence).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.addEventListener('load', function (e) { \
                 window.__type = e.type; \
                 window.__bubbles = e.bubbles; \
                 window.__cancelable = e.cancelable; \
                 window.__composed = e.composed; \
                 window.__target_is_window = e.target === window; \
                 window.__current_is_window = e.currentTarget === window; \
                 window.__phase = e.eventPhase; });",
            )
            .expect("the registration evaluates");
        engine
            .dispatch_page_load()
            .expect("the load dispatch resolves");
        assert_eq!(
            engine.evaluate("window.__type").expect("valid source"),
            ScriptValue::String("load".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__bubbles").expect("valid source"),
            ScriptValue::Boolean(false),
            "the browser's load event does not bubble (probe-measured)"
        );
        assert_eq!(
            engine
                .evaluate("window.__cancelable")
                .expect("valid source"),
            ScriptValue::Boolean(false),
            "the browser's load event is not cancelable (probe-measured)"
        );
        assert_eq!(
            engine.evaluate("window.__composed").expect("valid source"),
            ScriptValue::Boolean(false),
            "the browser's load event is not composed (probe-measured)"
        );
        assert_eq!(
            engine
                .evaluate("window.__target_is_window")
                .expect("valid source"),
            ScriptValue::Boolean(true),
            "the dispatch targets the window (the realm's shape — the browser reads the document)"
        );
        assert_eq!(
            engine
                .evaluate("window.__current_is_window")
                .expect("valid source"),
            ScriptValue::Boolean(true),
            "the window is the firing node"
        );
        assert_eq!(
            engine.evaluate("window.__phase").expect("valid source"),
            ScriptValue::Number(2.0),
            "the window listeners fire at-target"
        );
    }

    #[test]
    fn should_fire_load_listeners_in_registration_order_when_both_kinds_register() {
        // The at-target phase fires capture and non-capture registrations
        // in registration order (the D61 at-target shape — the window's
        // load listeners share the target with the event).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__order = ''; \
                 window.addEventListener('load', function () { window.__order += 'a'; }, false); \
                 window.addEventListener('load', function () { window.__order += 'b'; }, true);",
            )
            .expect("the registrations evaluate");
        engine
            .dispatch_page_load()
            .expect("the load dispatch resolves");
        assert_eq!(
            engine.evaluate("window.__order").expect("valid source"),
            ScriptValue::String("ab".to_owned()),
            "the at-target order is the registration order"
        );
    }

    #[test]
    fn should_drain_load_listener_jobs_between_listeners_when_a_listener_enqueues_a_job() {
        // The host-originated drain (the D115 host shape — the
        // dispatch_click precedent): the load dispatch empties the JS
        // stack at every listener return, so a job the first listener
        // enqueues has run by the time the second listener reads it.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.addEventListener('load', function () { \
                 Promise.resolve().then(function () { window.__mid = 1; }); }); \
                 window.addEventListener('load', function () { \
                 window.__saw_mid = window.__mid; });",
            )
            .expect("the registrations evaluate");
        engine
            .dispatch_page_load()
            .expect("the load dispatch resolves");
        assert_eq!(
            engine.evaluate("window.__saw_mid").expect("valid source"),
            ScriptValue::Number(1.0),
            "the first listener's job drained before the second listener ran"
        );
    }

    #[test]
    fn should_dispatch_load_without_listeners_as_a_no_op() {
        // A page without load listeners dispatches the event and nothing
        // consumes it (the dispatch_click no-listener shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .dispatch_page_load()
            .expect("the listener-less dispatch resolves");
    }

    #[test]
    fn should_fail_closed_when_a_load_listener_throws() {
        // The app reports and continues (the D26 posture — the page
        // survives a throwing load listener); the seam fails closed with
        // the taxonomy (the dispatch_click throwing-listener shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.addEventListener('load', function () { throw new TypeError('boom'); });",
            )
            .expect("the registration evaluates");
        let error = engine
            .dispatch_page_load()
            .expect_err("the throwing listener fails the dispatch");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }
}
