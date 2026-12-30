//! SQLite-backed storage for the rowser browser: history, bookmarks,
//! downloads, settings, and prefs (docs/decisions.md D10), starting with the
//! origin-scoped key-value store that backs `localStorage`/`sessionStorage`
//! (D77).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (tiers). The rusqlite types never cross this crate's API — callers see
//! only [`Storage`] and [`StorageError`] (the D55 seam discipline).

mod error;
mod store;

pub use error::StorageError;
pub use store::Storage;
