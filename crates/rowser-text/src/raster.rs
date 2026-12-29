//! Glyph rasterization on top of the Tier-A `ab_glyph` crate
//! (docs/decisions.md D2, D6, D29).
//!
//! `ab_glyph` (with its non-optional `ab_glyph_rasterizer` dependency) turns
//! TrueType/OpenType outlines into scaled curve sets and scanline-rasterizes
//! them with coverage values. Both crates were already in the locked
//! dependency graph via `winit -> sctk-adwaita`, so this seam adds **zero new
//! crates**. The engine semantics stay ours: what the seam owns is the pixel
//! contract — em-size input, 8-bit coverage output, placement offsets from
//! the pen origin — not the scaling/rasterization mechanics.
//!
//! Semantics pinned by this module (D29):
//!
//! - `size_px` is the **em size in pixels** (CSS `font-size` semantics),
//!   consistent with the shaping contract (D28: layout converts font-unit
//!   advances with the same `size_px / units_per_em` factor). Internally this
//!   maps to `ab_glyph`'s `PxScale` ("pixel height of text") via the
//!   documented relation `PxScale = px_per_em * height_unscaled /
//!   units_per_em`.
//! - Coverage is **8-bit alpha**, row-major, matching the D23 RGBA8 pixel
//!   model: `0` = uncovered, `255` = fully covered; the rasterizer's float
//!   coverage is clamped to `[0, 1]` and rounded to the nearest `u8`.
//! - `(left, top)` are the pixel offsets from the glyph's **pen origin**
//!   (the advance point, on the baseline) to the bitmap's top-left corner,
//!   in screen coordinates (y down, baseline at `y = 0`). Blit a bitmap at
//!   pen `(px, py)` with `dest = (px + left, py + top)`.
//! - Glyphs without a renderable outline (spaces, `.notdef`, degenerate
//!   outlines) rasterize to an **empty bitmap**, not an error — text
//!   rendering must not fail on a space.
//! - No hinting and no subpixel positioning in v0: the bitmap depends only
//!   on `(glyph, face, size_px)`; pen placement/rounding policy is the
//!   layout layer's job (D29).
//! - Rasterization is deterministic: no IO, no host-font dependence. Unit
//!   tests run against the committed `fixtures/fonts/rowser-test.ttf` via
//!   `include_bytes!` (compile-time embed; no runtime IO).

use std::fmt;

use ab_glyph::{Font, FontRef, Glyph, GlyphId, PxScale, point};

/// Errors returned by [`rasterize_glyph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterError {
    /// The font data is malformed, `face_index` does not select a face, or
    /// the face's metrics are unusable (zero/negative em height).
    InvalidFont,
    /// `glyph_id` is outside the font's glyph range (or not representable).
    GlyphOutOfRange,
    /// `size_px` is not a positive finite value, or the rasterized glyph
    /// would exceed the resource bounds (see `MAX_RASTER_DIMENSION`).
    InvalidSize,
}

impl fmt::Display for RasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RasterError::InvalidFont => write!(f, "font data is not a valid face"),
            RasterError::GlyphOutOfRange => write!(f, "glyph id is outside the font's glyph range"),
            RasterError::InvalidSize => {
                write!(
                    f,
                    "font size or rasterized glyph dimensions are out of range"
                )
            }
        }
    }
}

impl std::error::Error for RasterError {}

/// One rasterized glyph: an 8-bit coverage bitmap plus its placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RasterizedGlyph {
    /// Bitmap width in pixels.
    pub width: u32,
    /// Bitmap height in pixels.
    pub height: u32,
    /// Row-major 8-bit coverage, `width * height` bytes: `0` = uncovered,
    /// `255` = fully covered (see the module docs).
    pub coverage: Vec<u8>,
    /// Horizontal pixel offset from the pen origin to the bitmap's left
    /// edge (screen x, relative to the glyph's advance point).
    pub left: i32,
    /// Vertical pixel offset from the pen origin to the bitmap's top edge
    /// (screen y down; the pen origin sits on the baseline, `y = 0`).
    pub top: i32,
}

/// Upper bound for either bitmap dimension in pixels. Bounds allocation for
/// pathological fonts and oversized `size_px` values (D25's bomb-guard
/// precedent applied to glyph bitmaps).
const MAX_RASTER_DIMENSION: u32 = 8192;

/// Upper bound for bitmap corner coordinates, keeping `left`/`top` safely
/// inside `i32` for any accepted glyph.
const MAX_RASTER_COORDINATE: f32 = 1.0e7;

/// Rasterizes glyph `glyph_id` of the face at `face_index` of `font_data`
/// (TTF/OTF, possibly a collection) at em size `size_px` (D29).
///
/// The glyph is rasterized at the pen origin `(0, 0)`; the returned
/// [`RasterizedGlyph::left`]/[`RasterizedGlyph::top`] offsets tell the
/// caller where the bitmap sits relative to that origin. Glyphs without a
/// renderable outline yield an empty bitmap (module docs).
///
/// # Example
///
/// ```
/// # fn main() -> Result<(), rowser_text::RasterError> {
/// let font = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
/// let glyph = rowser_text::rasterize_glyph(font, 0, 1, 16.0)?;
/// assert!(glyph.width > 0 && glyph.height > 0);
/// assert!(glyph.coverage.contains(&255));
/// # Ok(())
/// # }
/// ```
pub fn rasterize_glyph(
    font_data: &[u8],
    face_index: u32,
    glyph_id: u32,
    size_px: f32,
) -> Result<RasterizedGlyph, RasterError> {
    if !size_px.is_finite() || size_px <= 0.0 {
        return Err(RasterError::InvalidSize);
    }
    let font = FontRef::try_from_slice_and_index(font_data, face_index)
        .map_err(|_| RasterError::InvalidFont)?;
    let glyph_index = u16::try_from(glyph_id).map_err(|_| RasterError::GlyphOutOfRange)?;
    if glyph_index as usize >= font.glyph_count() {
        return Err(RasterError::GlyphOutOfRange);
    }
    let units_per_em = font
        .units_per_em()
        .filter(|upem| *upem > 0.0)
        .ok_or(RasterError::InvalidFont)?;
    let height_unscaled = font.ascent_unscaled() - font.descent_unscaled();
    if height_unscaled.is_nan() || height_unscaled <= 0.0 {
        // NaN or non-positive em height: the face's metrics are unusable.
        return Err(RasterError::InvalidFont);
    }

    // ab_glyph's `PxScale` is the pixel height of the text; convert the em
    // size via the documented relation (module docs, D29).
    let px_scale = PxScale::from(size_px * height_unscaled / units_per_em);
    let glyph = Glyph {
        id: GlyphId(glyph_index),
        scale: px_scale,
        position: point(0.0, 0.0),
    };
    let Some(outlined) = font.outline_glyph(glyph) else {
        // No renderable outline (space, .notdef, degenerate): empty bitmap.
        return Ok(RasterizedGlyph {
            width: 0,
            height: 0,
            coverage: Vec::new(),
            left: 0,
            top: 0,
        });
    };

    // `px_bounds` is already floored/ceiled to whole pixels in the same
    // space as the (zero) glyph position: y-down screen coordinates with
    // the pen origin on the baseline.
    let bounds = outlined.px_bounds();
    let coords = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
    if !coords
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_RASTER_COORDINATE)
    {
        return Err(RasterError::InvalidSize);
    }
    let width = bounds.max.x - bounds.min.x;
    let height = bounds.max.y - bounds.min.y;
    // Both coordinates were validated finite above, so these differences
    // are finite too; NaN cannot slip through these comparisons.
    if width < 0.0
        || width > MAX_RASTER_DIMENSION as f32
        || height < 0.0
        || height > MAX_RASTER_DIMENSION as f32
    {
        return Err(RasterError::InvalidSize);
    }
    let width = width as u32;
    let height = height as u32;

    let mut coverage = vec![0u8; width as usize * height as usize];
    outlined.draw(|x, y, cov| {
        let idx = y as usize * width as usize + x as usize;
        coverage[idx] = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
    });

    Ok(RasterizedGlyph {
        width,
        height,
        coverage,
        left: bounds.min.x as i32,
        top: bounds.min.y as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed deterministic test font (see
    /// `fixtures/fonts/generate_test_font.py`). Embedded at compile time:
    /// unit tests stay IO-free and host-independent.
    const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

    // The fixture's mapped glyphs ('A', 'B', 'C', 'ä') all share one
    // rectangle outline: font-unit bbox (50, 0)-(450, 700), y-up, with
    // units_per_em = 1000 and ascender/descender 800/-200 (height 1000).
    // At em size S the px-per-font-unit factor is therefore exactly
    // k = S / 1000, and the ink spans screen coords x in [0.05*S, 0.45*S],
    // y in [-0.7*S, 0] (baseline at y = 0, y down).

    /// Pixel accessor for the 7-wide bitmaps produced at size 15.
    fn px_at(g: &RasterizedGlyph, row: usize, col: usize) -> u8 {
        g.coverage[row * g.width as usize + col]
    }

    #[test]
    fn should_rasterize_rectangle_glyph_with_exact_geometry_at_pixel_aligned_size() {
        // Size 20 => k = 0.02: ink x [1, 9], y [-14, 0] — every outline
        // edge lands exactly on a pixel boundary, so the bitmap is fully
        // covered (no antialiasing) and 8x14 px at (1, -14).
        let g = rasterize_glyph(TEST_FONT, 0, 1, 20.0).expect("test font must rasterize");
        assert_eq!((g.width, g.height), (8, 14));
        assert_eq!((g.left, g.top), (1, -14));
        assert_eq!(g.coverage.len(), 8 * 14);
        assert!(
            g.coverage.iter().all(|&c| c == 255),
            "aligned edges must give full coverage"
        );
    }

    #[test]
    fn should_antialias_and_place_partial_pixels_at_fractional_size() {
        // Size 15 => k = 0.015: ink x [0.75, 6.75], y [-10.5, 0].
        // left = floor(0.75) = 0, top = floor(-10.5) = -11,
        // width = ceil(6.75) - 0 = 7, height = 0 - (-11) = 11.
        // Column coverage: c0 = 0.25, c1..5 = 1, c6 = 0.75.
        // Row coverage:    r0 = 0.5,  r1..10 = 1.
        let g = rasterize_glyph(TEST_FONT, 0, 1, 15.0).expect("test font must rasterize");
        assert_eq!((g.width, g.height), (7, 11));
        assert_eq!((g.left, g.top), (0, -11));
        assert_eq!(px_at(&g, 0, 0), 32); // 0.125 * 255 = 31.875 -> 32
        assert_eq!(px_at(&g, 0, 1), 128); // 0.5 * 255 = 127.5 -> 128
        assert_eq!(px_at(&g, 0, 6), 96); // 0.375 * 255 = 95.625 -> 96
        assert_eq!(px_at(&g, 1, 0), 64); // 0.25 * 255 = 63.75 -> 64
        assert_eq!(px_at(&g, 1, 6), 191); // 0.75 * 255 = 191.25 -> 191
        assert_eq!(px_at(&g, 5, 3), 255); // interior
        assert_eq!(px_at(&g, 10, 6), 191); // bottom-right partial column
        // True ink area = 6.0 * 10.5 = 63 px^2 => 16065 u8 units; rounding
        // of the 42 partial pixels moves the sum by a few units at most.
        let total: u64 = g.coverage.iter().map(|&c| c as u64).sum();
        assert!(
            (16_000..=16_130).contains(&total),
            "ink mass {total} outside rounding tolerance of 16065"
        );
    }

    #[test]
    fn should_produce_identical_bitmaps_for_glyphs_sharing_the_outline() {
        // Fixture characteristic: 'A', 'B', 'C' and 'ä' share the same
        // rectangle outline (only their advances differ), so at one size
        // they rasterize to identical bitmaps.
        let a = rasterize_glyph(TEST_FONT, 0, 1, 15.0).expect("gid 1");
        let b = rasterize_glyph(TEST_FONT, 0, 2, 15.0).expect("gid 2");
        let c = rasterize_glyph(TEST_FONT, 0, 3, 15.0).expect("gid 3");
        let ae = rasterize_glyph(TEST_FONT, 0, 4, 15.0).expect("gid 4");
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(c, ae);
    }

    #[test]
    fn should_return_empty_bitmap_for_glyph_without_outline() {
        // .notdef (gid 0) has no outline in the fixture: an empty bitmap,
        // not an error — a space must not fail text rendering (D29).
        let g = rasterize_glyph(TEST_FONT, 0, 0, 16.0).expect(".notdef must rasterize empty");
        assert_eq!((g.width, g.height), (0, 0));
        assert!(g.coverage.is_empty());
        assert_eq!((g.left, g.top), (0, 0));
    }

    #[test]
    fn should_be_deterministic_for_same_inputs() {
        let first = rasterize_glyph(TEST_FONT, 0, 1, 15.0).expect("test font must rasterize");
        let second = rasterize_glyph(TEST_FONT, 0, 1, 15.0).expect("test font must rasterize");
        assert_eq!(first, second);
    }

    #[test]
    fn should_error_on_glyph_id_out_of_range() {
        // The fixture has 5 glyphs (0..=4).
        let result = rasterize_glyph(TEST_FONT, 0, 5, 16.0);
        assert_eq!(result, Err(RasterError::GlyphOutOfRange));
        // Beyond u16::MAX: not representable as an ab_glyph GlyphId.
        let result = rasterize_glyph(TEST_FONT, 0, 70_000, 16.0);
        assert_eq!(result, Err(RasterError::GlyphOutOfRange));
    }

    #[test]
    fn should_error_on_invalid_font_data() {
        let result = rasterize_glyph(b"definitely not a font", 0, 1, 16.0);
        assert_eq!(result, Err(RasterError::InvalidFont));
    }

    #[test]
    fn should_error_on_out_of_range_face_index() {
        // The test font is a single-face font: index 1 must fail.
        let result = rasterize_glyph(TEST_FONT, 1, 1, 16.0);
        assert_eq!(result, Err(RasterError::InvalidFont));
    }

    #[test]
    fn should_error_on_non_positive_or_non_finite_size() {
        for size in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let result = rasterize_glyph(TEST_FONT, 0, 1, size);
            assert_eq!(result, Err(RasterError::InvalidSize), "size {size}");
        }
    }

    #[test]
    fn should_error_when_bitmap_exceeds_dimension_cap() {
        // Size 1e7 => k = 1e4: the rectangle would need ~3.5M px across.
        // The cap must fire before any allocation.
        let result = rasterize_glyph(TEST_FONT, 0, 1, 1.0e7);
        assert_eq!(result, Err(RasterError::InvalidSize));
    }
}
