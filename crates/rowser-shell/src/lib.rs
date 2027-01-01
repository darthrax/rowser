//! Browser behavior: navigation, history, downloads, sessions, permissions.
//!
//! Skeleton created during Phase 0 workspace bootstrap; the **navigation
//! surface** (leg 60, D68) is the first landed slice: the shell owns wall
//! time and the cookie jar's lifetime over the net stack. See
//! docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md (tiers).

mod downloads;
mod media;
mod navigation;

pub use downloads::{DownloadError, initiate_download, retry_download, safe_download_filename};
pub use media::{MediaLoadError, MediaResource, load_media_resource};
pub use navigation::{NavError, Navigation, NavigationResult};
