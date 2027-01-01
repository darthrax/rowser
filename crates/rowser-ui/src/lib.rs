//! Browser UI surfaces: tabs, omnibox, panels, context menus, settings.
//!
//! The history listing's display layer landed with leg 131 (D138 —
//! features.md C4's listing half): [`history`] maps the D136 visit store's
//! rows onto the windowed history page's document — the UTC timestamp
//! formatting, the label fallback, and the escaped listing HTML the
//! windowed presentation rides. The bookmark listing's display layer
//! landed with leg 133 (D140 — features.md C5's listing half): [`bookmarks`]
//! maps the D139 bookmark store's rows onto the windowed bookmark page's
//! document — the same label fallback, the D138 timestamp formatting,
//! and the escaped listing HTML. The download shelf's display layer
//! landed with leg 136 (D143 — features.md C6's listing half): [`downloads`]
//! maps the D142 download store's rows onto the windowed download shelf
//! page's document — the state labels, the progress text, the D138
//! timestamp formatting, and the escaped listing HTML. The error page's
//! display layer landed with leg 143 (D151 — features.md C13): [`errors`]
//! builds the windowed error page's document — the failed URL, the
//! failure reason, and the RETRY anchor — over the D138 escape. The
//! settings page's display layer landed with leg 152 (D160 —
//! features.md C11's surface): [`settings`] maps the D160 settings
//! store's reads onto the windowed settings page's document — the
//! per-setting rows over the D138 house band vocabulary. The rest
//! of the crate stays the Phase 0 skeleton — see docs/from-scratch-plan.md
//! §2 (crate table) and docs/decisions.md (tiers).

pub mod bookmarks;
pub mod downloads;
pub mod errors;
pub mod history;
pub mod settings;
