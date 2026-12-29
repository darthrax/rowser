//! Rendering backend for rowser: a CPU rasterizer (the deterministic,
//! GPU-free path) and, later, the wgpu backend that must match it pixel for
//! pixel (docs/decisions.md D4).
//!
//! Phase 1 slice: the paint display list ([`paint`]) and the CPU rasterizer
//! ([`raster`]). Both are pure logic and fully unit-testable without a
//! window or GPU.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 1).

pub mod gpu;
pub mod paint;
pub mod raster;
pub mod screenshot;

pub use gpu::{GpuBackend, GpuError, GpuRenderer, TextureDims};
pub use paint::{Color, DisplayList, GlyphBitmap, PaintOp, Rect};
pub use raster::Framebuffer;
pub use screenshot::{PngError, encode_png};
