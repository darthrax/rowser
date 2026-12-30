//! JS glue over the vendored engine: Web IDL bindings, timers, DOM bridging.
//!
//! This crate owns every seam between the browser and JavaScript (docs/decisions.md
//! D3/D13): the vendored engine owns only ECMAScript; all bindings, timers, and the
//! DOM bridge are our code. Phase 3 lands the seam in slices — this module is the
//! first: pure ECMAScript evaluation behind a typed, fail-closed boundary
//! ([`JsEngine`], D55). DOM bridging, timers, and `fetch`/XHR ride later slices;
//! the engine type never leaks past this crate's public API.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md (tiers).

mod engine;

pub use engine::{JsEngine, ScriptError, ScriptValue};
