//! SQLite-backed storage for the rowser browser: history, bookmarks,
//! downloads, settings, and prefs (docs/decisions.md D10), starting with
//! the origin-scoped key-value store that backs `localStorage`/
//! `sessionStorage` (D77) and the visit history that backs the Phase 4
//! history surfaces (D136 — features.md C4).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (tiers). The rusqlite types never cross this crate's API — callers see
//! only [`Storage`], [`Visit`], and [`StorageError`] (the D55 seam
//! discipline).

mod error;
mod history;
mod store;
mod ulid;

pub use error::StorageError;
pub use history::Visit;
pub use store::Storage;
