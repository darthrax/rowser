//! Font metrics seam on top of the Tier-A `ab_glyph` crate
//! (docs/decisions.md D2, D6, D30).
//!
//! Layout needs face metrics to convert font-unit values (shaping advances,
//! D28) into device pixels and to size line boxes: `advance_px = font_units ×
//! size_px / units_per_em`. This seam exposes those metrics behind our own
//! types so engine code never depends on `ab_glyph`/`ttf-parser` types
//! (same policy as [`crate::FaceId`] (D27), [`crate::ShapedGlyph`] (D28),
//! [`crate::RasterizedGlyph`] (D29)).
//!
//! Semantics pinned by this module (D30):
//!
//! - All values are in **font units** (the "unscaled" ab_glyph contract):
//!   `units_per_em` from `head.unitsPerEm`; `ascent`/`descent` from the face's
//!   vertical metrics — ab_glyph/ttf-parser pick the OS/2 typographic
//!   ascender/descender when the font is version ≥ 4 with the
//!   USE_TYPO_METRICS fsSelection bit set, and hhea otherwise. `descent` is
//!   negative (or zero) below the baseline; y is up.
//! - `line_gap` is the hhea line gap.
//! - The conversion to pixels is layout's job (D28 precedent): this seam
//!   never scales.
//! - Metrics are deterministic: no IO, no host-font dependence. Unit tests
//!   run against the committed `fixtures/fonts/rowser-test.ttf` via
//!   `include_bytes!` (compile-time embed; no runtime IO).

use std::fmt;

use ab_glyph::{Font, FontRef};

/// Font metrics of one face, in font units (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Font units per em (`head.unitsPerEm`); always positive.
    pub units_per_em: f32,
    /// Ascent above the baseline in font units (y up; positive).
    pub ascent: f32,
    /// Descent below the baseline in font units (y up; negative or zero).
    pub descent: f32,
    /// Line gap (hhea `lineGap`) in font units.
    pub line_gap: f32,
}

impl FontMetrics {
    /// Em height in font units (`ascent - descent`).
    #[must_use]
    pub fn height(&self) -> f32 {
        self.ascent - self.descent
    }
}

/// Errors returned by [`font_metrics`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricsError {
    /// The font data is malformed, `face_index` does not select a face, or
    /// the face's metrics are unusable (non-positive or non-finite).
    InvalidFont,
}

impl fmt::Display for MetricsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetricsError::InvalidFont => write!(f, "font data is not a valid face"),
        }
    }
}

impl std::error::Error for MetricsError {}

/// Returns the metrics of the face at `face_index` of `font_data`
/// (TTF/OTF, possibly a collection), in font units (D30).
///
/// # Example
///
/// ```
/// # fn main() -> Result<(), rowser_text::MetricsError> {
/// let font = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
/// let metrics = rowser_text::font_metrics(font, 0)?;
/// assert_eq!(metrics.units_per_em, 1000.0);
/// assert_eq!((metrics.ascent, metrics.descent, metrics.line_gap), (800.0, -200.0, 0.0));
/// # Ok(())
/// # }
/// ```
pub fn font_metrics(font_data: &[u8], face_index: u32) -> Result<FontMetrics, MetricsError> {
    let font = FontRef::try_from_slice_and_index(font_data, face_index)
        .map_err(|_| MetricsError::InvalidFont)?;
    // Defensive boundary validation (same spirit as the raster seam's em
    // height check): a face whose metrics are non-positive or non-finite is
    // unusable for layout.
    let units_per_em = font
        .units_per_em()
        .filter(|upem| *upem > 0.0 && upem.is_finite())
        .ok_or(MetricsError::InvalidFont)?;
    let ascent = font.ascent_unscaled();
    let descent = font.descent_unscaled();
    let line_gap = font.line_gap_unscaled();
    if ![ascent, descent, line_gap].iter().all(|v| v.is_finite()) {
        return Err(MetricsError::InvalidFont);
    }
    Ok(FontMetrics {
        units_per_em,
        ascent,
        descent,
        line_gap,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed deterministic test font (see
    /// `fixtures/fonts/generate_test_font.py`). Embedded at compile time:
    /// unit tests stay IO-free and host-independent.
    const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

    #[test]
    fn should_report_fixture_font_metrics_in_font_units() {
        // The generator declares unitsPerEm = 1000, hhea ascender 800 /
        // descender -200 / lineGap 0, and OS/2 v4 with fsSelection 0x40
        // (no USE_TYPO_METRICS bit), so the reported metrics are exactly the
        // hhea values (module docs).
        let m = font_metrics(TEST_FONT, 0).expect("test font must report metrics");
        assert_eq!(
            m,
            FontMetrics {
                units_per_em: 1000.0,
                ascent: 800.0,
                descent: -200.0,
                line_gap: 0.0,
            }
        );
        assert_eq!(m.height(), 1000.0);
    }

    #[test]
    fn should_error_on_invalid_font_data() {
        let result = font_metrics(b"definitely not a font", 0);
        assert_eq!(result, Err(MetricsError::InvalidFont));
    }

    #[test]
    fn should_error_on_out_of_range_face_index() {
        // The test font is a single-face font: index 1 must fail.
        let result = font_metrics(TEST_FONT, 1);
        assert_eq!(result, Err(MetricsError::InvalidFont));
    }
}
