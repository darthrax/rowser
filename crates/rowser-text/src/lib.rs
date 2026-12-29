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
//!
//! Shaping, glyph rasterization, bidi, and line breaking land in later legs
//! (docs/decisions.md D6, D27). This crate does **not** render text; the
//! byte-compared screenshot reference (D24) is untouched.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (D2 tiers, D6 text, D27 font discovery/matching).

mod matching;
mod system;

pub use matching::{FaceDescriptor, FontRequest};
pub use system::{FaceId, FontMatch, FontSystem};
