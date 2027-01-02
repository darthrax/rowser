//! JS glue over the vendored engine: Web IDL bindings, timers, DOM bridging.
//!
//! This crate owns every seam between the browser and JavaScript (docs/decisions.md
//! D3/D13): the vendored engine owns only ECMAScript; all bindings, timers, and the
//! DOM bridge are our code. Phase 3 lands the seam in slices — this module is the
//! first: pure ECMAScript evaluation behind a typed, fail-closed boundary
//! ([`JsEngine`], D55), then the event-loop surface (promise-job flushing and the
//! `setTimeout`/`clearTimeout` timer queue over a host-driven virtual clock, D56),
//! then the event model (`Event`/`CustomEvent` + `addEventListener`/
//! `removeEventListener`/`dispatchEvent` over per-target listener stores, D57),
//! then the DOM bridge (`document`/`window` + element/text nodes as event
//! targets, D58), then hydration (a parsed `rowser-dom` document mirrored
//! into the realm body under the DOM bridge, D59), then the windowed
//! click→dispatch wiring (the hydration element map + `dispatch_click` —
//! the app-side hit resolution, D60), then event propagation (the
//! capture/bubble phases over the realm tree — node-scoped stop semantics,
//! D61), then selector queries (`querySelector`/`querySelectorAll` over the
//! realm tree — the `rowser-css` selector subset, D62), then the document
//! event trio (`document` as a first-class event target — document
//! delegation over the D61 propagation path, D63), then the element
//! `classList` surface (the DOMTokenList shape over the reflected `class`
//! attribute, D78), then inline script
//! execution (the page-load script pass over the source tree — report-and-
//! continue, D73), then the event-loop tick (the windowed path drives the
//! realm's loop — D74), then the fetch glue (the `fetch` global over a
//! hidden fetch queue + the typed drain/settle seam, D75), then the
//! `XMLHttpRequest` surface over the same queue (D76), then the Web
//! Storage consumer chain (the realm-side `localStorage`/`sessionStorage`
//! globals over the `rowser-storage` store's data shape — the in-memory
//! mirror + the typed write-queue drain, D79), then the realm snapshot
//! (the realm tree mirrored back into a `rowser-dom` document + the
//! canonical signature — the realm→layout wiring, D83), then the element
//! `style` surface (the CSSStyleDeclaration v0 shape over the reflected
//! `style` attribute — the D88 inline tier's realm consumer, D102), then the
//! realm-side `WebSocket` global over the hidden store + the lifecycle
//! delivery seam (the plan §1 JS-APIs floor's WebSocket item's realm
//! surface — the D96–D99 net layers' consumer, D100), then the
//! attribute-name + attribute-node surface (`getAttributeNames` + the
//! `attributes` NamedNodeMap v0 + the `Attr` node v0 over the reflected
//! attribute state, plus the `nodeValue`/`data` text-value reads — the
//! D105 recorded list's remaining basic-DOM item, D110), then the
//! element-aware traversal reads (`firstElementChild`/`lastElementChild`/
//! `previousElementSibling`/`nextElementSibling` over the hidden `kids`
//! state — the D105 list's remaining named item and its family
//! complement, D111), then the listener options + capture-qualified
//! removal (`once` auto-removal + `passive` preventDefault-suppression +
//! the removal capture match — the D57/D61 recorded options family closes,
//! D112), then the event-phase property + the phase-constants family
//! (`eventPhase` tracks the running phase — 1 capturing, 2 at-target,
//! 3 bubbling — resetting to NONE before the checkpoint; the four phase
//! constants ride the `Event` constructor — the D61 recorded refinement
//! closes, D113), then the text-node event targets
//! (`addEventListener`/`removeEventListener`/`dispatchEvent` on text
//! nodes — a text node is a full EventTarget riding the same shims as
//! every element; the D57/D61 recorded "text nodes are not event
//! targets" item closes, D114), then registration dedup (the DOM "add"
//! rule — an identical (event type, callback identity, capture)
//! registration is not re-added; the D57/D61 recorded deduplication item
//! closes, D116), then the `queueMicrotask` global (the callback rides
//! the same microtask FIFO as the promise jobs — the D56 recorded
//! item closes, D117), then the HTML attribute-name rule (the
//! attribute-name comparison is ASCII case-insensitive — every write
//! stores the name lowercased and every lookup lowercases the given name;
//! the D58 recorded item closes, D120), then the `createAttribute`
//! producer (the detached `Attr` node — the D110/D120 recorded gap
//! closes; the name rides the D120 rule and `setNamedItem` applies and
//! attaches it, D121), then URL userinfo (the D93 recorded
//! refinement-list gap closes — the D65 parser's userinfo components
//! ride the last-`@` split + the first-`:` split + the userinfo
//! percent-encode set; the realm exposes `username`/`password` — D123),
//! then the realm-side `HTMLMediaElement` surface (the `<audio>`/`<video>`
//! element surface — the D167 state spine's binding-layer mirror: the
//! hydration attribute seed + the property/method surface + the event
//! vocabulary over the D57/D61 event model + the host-feed seams — the
//! Phase 5 realm-surface leg, D172), then the realm-side
//! `HTMLTrackElement` surface (the `<track>` element surface — the D186
//! WebVTT parser's first consumer: the hydration attribute seed + the
//! getter-only surface + the media-pairing discovery seam — the Phase 5
//! captions leg, D187; the stable `TextTrack` object + the ready-state
//! host feed landed at D190; the cue-list feed — the stable
//! `cues`/`activeCues` surfaces + the live `activeCues` recompute +
//! the `media_note_track_cues` host-feed seam — landed at D191; the
//! cue-event pass — the `last_active` snapshot baseline +
//! `media_check_cue_events` dispatching `cuechange` at the track
//! element on an active-set change — landed at D192). The
//! engine type never leaks past this crate's public API.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md (tiers).

mod attributes;
mod class_list;
mod cookie;
mod dom;
mod engine;
mod events;
mod fetch;
mod headers;
mod history;
mod hydration;
mod location;
mod media;
mod query;
mod scripts;
mod search_params;
mod snapshot;
mod storage;
mod style;
mod timers;
mod track;
mod url;
mod websocket;
mod xhr;

pub use engine::{InlineScriptReport, JsEngine, ScriptError, ScriptValue};
pub use fetch::{FetchOutcome, PendingFetch};
pub use media::{MediaDisplayState, MediaLoadIntent};
pub use scripts::{ScriptSlot, collect_script_slots};
pub use snapshot::RealmSnapshot;
pub use storage::{StorageWrite, StorageWriteKind, StorageWriteOp};
pub use track::{MediaTrackIntent, TrackCueFeed};
pub use websocket::{WsOpenRequest, WsSend, WsSendRequest};
