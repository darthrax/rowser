//! Image decode, resize, and cache for browser image elements.
//!
//! `rowser-image` is the seam between encoded image bytes (PNG/JPEG/GIF/WebP,
//! docs/decisions.md D7) and the render pipeline's RGBA8 pixel model (D23):
//!
//! - [`decode`] sniffs the format, enforces the [`MAX_IMAGE_PIXELS`] bomb guard,
//!   and decodes to an [`Image`] (straight-alpha RGBA8). Animated formats decode
//!   their first frame in v1; inline SVG is engine semantics and lands with
//!   Phase 2, not here.
//! - [`Image::resize`] rescales with nearest-neighbor sampling (v1 semantics;
//!   smoothing is later polish).
//! - [`ImageCache`] is a bounded LRU cache keyed on the encoded source bytes.
//!
//! Decoders are the pinned `image` crate (Tier A per D2); format policy, limits,
//! the pixel model, resize, and cache semantics are ours (plan §2 crate table).

mod cache;
mod decode;
mod error;
mod pixels;

pub use cache::ImageCache;
pub use decode::decode;
pub use error::ImageError;
pub use pixels::{Image, MAX_IMAGE_PIXELS};
