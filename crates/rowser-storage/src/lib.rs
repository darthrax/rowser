//! SQLite-backed storage for the rowser browser: history, bookmarks,
//! downloads, settings, and prefs (docs/decisions.md D10), starting with
//! the origin-scoped key-value store that backs `localStorage`/
//! `sessionStorage` (D77), the visit history that backs the Phase 4
//! history surfaces (D136 — features.md C4), the bookmark store that
//! backs the Phase 4 bookmark surfaces (D139 — features.md C5), the
//! download store that backs the Phase 4 download surfaces (D142 —
//! features.md C6/M14), and the settings store that backs the Phase 4
//! settings surface (D160 — features.md C11).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (tiers). The rusqlite types never cross this crate's API — callers see
//! only [`Storage`], [`Visit`], [`Bookmark`], [`Download`],
//! [`DownloadState`], and [`StorageError`] (the D55 seam discipline).

mod bookmarks;
mod downloads;
mod error;
mod history;
mod settings;
mod store;
mod ulid;

pub use bookmarks::Bookmark;
pub use downloads::{Download, DownloadState};
pub use error::StorageError;
pub use history::Visit;
pub use store::Storage;
