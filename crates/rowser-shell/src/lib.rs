//! Browser behavior: navigation, history, downloads, sessions, permissions.
//!
//! Skeleton created during Phase 0 workspace bootstrap; the **navigation
//! surface** (leg 60, D68) is the first landed slice: the shell owns wall
//! time and the cookie jar's lifetime over the net stack. See
//! docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md (tiers).

mod navigation;

pub use navigation::{NavError, Navigation, NavigationResult};
