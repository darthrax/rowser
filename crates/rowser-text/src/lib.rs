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
//! - [`bidi`]: Unicode Bidirectional Algorithm (UAX #9) run segmentation,
//!   v0 subset (D31): strong/neutral classification, neutral resolution,
//!   and run merging above the shaping seam.
//! - [`linebreak`]: greedy line breaking over shaped bidi runs (D31):
//!   whitespace break opportunities, float pen accumulation (D30), and
//!   start-aligned line placement for both base directions.
//! - [`raster`]: glyph rasterization on top of the Tier-A `ab_glyph` crate
//!   (already in the locked tree via winit): em-size input, 8-bit coverage
//!   bitmaps, and placement offsets from the pen origin (D29).
//! - [`metrics`]: face font metrics (units per em, ascent/descent, line gap)
//!   in font units, the input layout needs to convert font-unit advances to
//!   pixels and size line boxes (D30).
//!
//! This crate does **not** render text into the page; the byte-compared
//! screenshot reference (D24) is untouched.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (D2 tiers, D6 text, D27 font discovery/matching).

mod bidi;
mod linebreak;
mod matching;
mod metrics;
mod raster;
mod shaping;
mod system;

pub use bidi::{BidiRun, bidi_runs};
pub use linebreak::{LayoutError, LineBox, Paragraph, PlacedGlyph, layout_lines};
pub use matching::{FaceDescriptor, FontRequest};
pub use metrics::{FontMetrics, MetricsError, font_metrics};
pub use raster::{RasterError, RasterizedGlyph, rasterize_glyph};
pub use shaping::{ShapeError, ShapedGlyph, TextDirection, shape};
pub use system::{FaceId, FontMatch, FontSystem};
