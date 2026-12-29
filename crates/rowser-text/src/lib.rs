//! Text shaping, font matching, bidi, and line breaking.
//!
//! # Crate layout (Phase 1, leg 8)
//!
//! - [`matching`]: the pure CSS-like font-matching policy (family priority,
//!   style compatibility, weight/stretch ranking). This is engine semantics
//!   (Tier C — our code) and is unit-testable without any IO.
//! - [`system`]: font discovery on top of the Tier-A `fontdb` crate
//!   (system font directories, in-memory font data for the future
//!   `@font-face` path) plus the `FontSystem` query entry point that combines
//!   discovery with the pure matching policy.
//! - [`shaping`]: text shaping on top of the Tier-A `rustybuzz` crate
//!   (HarfBuzz port): glyph mapping, advances, and clusters behind our own
//!   seam types. Bidi reordering and line breaking remain our Tier-C code
//!   (docs/decisions.md D6, D28).
//!
//! Glyph rasterization, bidi, and line breaking land in later legs.
//! This crate does **not** render text; the byte-compared screenshot
//! reference (D24) is untouched.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (D2 tiers, D6 text, D27 font discovery/matching).

mod matching;
mod shaping;
mod system;

pub use matching::{FaceDescriptor, FontRequest};
pub use shaping::{ShapeError, ShapedGlyph, TextDirection, shape};
pub use system::{FaceId, FontMatch, FontSystem};
