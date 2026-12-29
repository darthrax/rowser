//! Text shaping on top of the Tier-A `rustybuzz` crate (docs/decisions.md
//! D2, D6, D28).
//!
//! `rustybuzz` is the pure-Rust HarfBuzz port: it owns OpenType shaping
//! mechanics (glyph mapping, GSUB/GPOS, kerning, mark positioning, …). The
//! seam types here are ours (engine semantics, Tier C): shaped glyphs, text
//! direction, and errors are `rowser-text` types so the rest of the engine
//! never depends on `rustybuzz` types (same policy as [`crate::FaceId`] over
//! `fontdb`, D27).
//!
//! Semantics pinned by this module (D28):
//!
//! - Advances and offsets are in **font units** (`rustybuzz` returns them
//!   unscaled; `points_per_em` only affects Apple AAT optical sizing). The
//!   conversion to device pixels (`advance_px = font_units * size_px /
//!   units_per_em`) is layout's job, not shaping's.
//! - Cluster values are **UTF-8 byte offsets** into the input text (the
//!   `rustybuzz` `push_str` convention), which slice `&str` directly.
//! - Bidi: `rustybuzz` follows HarfBuzz semantics — it shapes in the native
//!   direction and reverses the whole buffer for backward directions, but it
//!   does **not** run the Unicode Bidirectional Algorithm (mixed-direction
//!   runs, embeddings, neutrals). UBA run segmentation and line breaking are
//!   our Tier-C layout code above this seam (D6, D28): shape per run with
//!   the run's direction, and let this module's reversal produce visual
//!   order within each run.
//! - Shaping is deterministic: no IO, no host-font dependence. Unit tests run
//!   against the committed `fixtures/fonts/rowser-test.ttf` via
//!   `include_bytes!` (compile-time embed; no runtime IO).

use std::fmt;

/// One shaped glyph plus its position, in shaping output order.
///
/// Advances and offsets are in **font units** (see the module docs). `cluster`
/// is the UTF-8 byte offset of the grapheme this glyph came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapedGlyph {
    /// Glyph id within the shaped face (0 = `.notdef` for unmapped input).
    pub glyph_id: u32,
    /// UTF-8 byte offset into the input text of the source grapheme.
    pub cluster: u32,
    /// Horizontal advance in font units.
    pub x_advance: i32,
    /// Vertical advance in font units.
    pub y_advance: i32,
    /// Horizontal offset before drawing, in font units.
    pub x_offset: i32,
    /// Vertical offset before drawing, in font units.
    pub y_offset: i32,
}

/// The direction text is laid out in.
///
/// Mirrors the CSS `direction`/`writing-mode` basics (D6: basic RTL). Note
/// that this selects the shaping *context* only; run reordering is the bidi
/// layer's job (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextDirection {
    /// Horizontal, left to right (the CSS initial value).
    #[default]
    LeftToRight,
    /// Horizontal, right to left.
    RightToLeft,
    /// Vertical, top to bottom.
    TopToBottom,
    /// Vertical, bottom to top.
    BottomToTop,
}

impl TextDirection {
    /// Whether the direction is horizontal (left-to-right or right-to-left).
    ///
    /// Bidi run segmentation and line breaking (v0, D31) support horizontal
    /// directions only; vertical writing modes are a later refinement.
    #[must_use]
    pub fn is_horizontal(&self) -> bool {
        matches!(
            self,
            TextDirection::LeftToRight | TextDirection::RightToLeft
        )
    }
}

impl From<TextDirection> for rustybuzz::Direction {
    fn from(direction: TextDirection) -> Self {
        match direction {
            TextDirection::LeftToRight => rustybuzz::Direction::LeftToRight,
            TextDirection::RightToLeft => rustybuzz::Direction::RightToLeft,
            TextDirection::TopToBottom => rustybuzz::Direction::TopToBottom,
            TextDirection::BottomToTop => rustybuzz::Direction::BottomToTop,
        }
    }
}

/// Errors returned by [`shape`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeError {
    /// The font data is malformed, or `face_index` does not select a face.
    InvalidFont,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeError::InvalidFont => write!(f, "font data is not a valid face"),
        }
    }
}

impl std::error::Error for ShapeError {}

/// Shapes `text` with the face at `face_index` of `font_data` (TTF/OTF,
/// possibly a collection).
///
/// Empty text shapes to an empty vector. Output glyphs are in **visual**
/// order: for backward directions (`RightToLeft`, `BottomToTop`) the buffer
/// is reversed as a whole (HarfBuzz semantics); full bidi run segmentation is
/// layered above this seam (module docs). Advances/offsets are in font units;
/// clusters are UTF-8 byte offsets into `text` and travel with their glyph.
///
/// # Example
///
/// ```
/// # fn main() -> Result<(), rowser_text::ShapeError> {
/// let font = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
/// let glyphs = rowser_text::shape(font, 0, "AB", rowser_text::TextDirection::LeftToRight)?;
/// assert_eq!(glyphs.len(), 2);
/// assert_eq!(glyphs[0].glyph_id, 1);
/// assert_eq!(glyphs[0].x_advance, 500);
/// # Ok(())
/// # }
/// ```
pub fn shape(
    font_data: &[u8],
    face_index: u32,
    text: &str,
    direction: TextDirection,
) -> Result<Vec<ShapedGlyph>, ShapeError> {
    let face = rustybuzz::Face::from_slice(font_data, face_index).ok_or(ShapeError::InvalidFont)?;
    if text.is_empty() {
        return Ok(Vec::new());
    }

    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(direction.into());

    let glyphs = rustybuzz::shape(&face, &[], buffer);
    let infos = glyphs.glyph_infos();
    let positions = glyphs.glyph_positions();
    // rustybuzz emits exactly one position per output glyph; the zip below
    // is total, and the unit tests assert the 1:1 shape via advance checks.
    Ok(infos
        .iter()
        .zip(positions.iter())
        .map(|(info, pos)| ShapedGlyph {
            glyph_id: info.glyph_id,
            cluster: info.cluster,
            x_advance: pos.x_advance,
            y_advance: pos.y_advance,
            x_offset: pos.x_offset,
            y_offset: pos.y_offset,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed deterministic test font (see
    /// `fixtures/fonts/generate_test_font.py`). Embedded at compile time:
    /// unit tests stay IO-free and host-independent.
    const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

    /// Glyph advances of the test font: .notdef=300, 'A'=500, 'B'=600,
    /// 'C'=700, 'ä'=550.
    fn ltr(text: &str) -> Vec<ShapedGlyph> {
        shape(TEST_FONT, 0, text, TextDirection::LeftToRight).expect("test font must shape")
    }

    #[test]
    fn should_map_ascii_text_to_glyph_ids_advances_and_clusters() {
        let glyphs = ltr("ABC");
        assert_eq!(
            glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        // Clusters are UTF-8 byte offsets; ASCII bytes == chars.
        assert_eq!(
            glyphs.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(
            glyphs.iter().map(|g| g.x_advance).collect::<Vec<_>>(),
            vec![500, 600, 700]
        );
        // A plain font without GPOS/kerning must not invent offsets.
        assert!(
            glyphs
                .iter()
                .all(|g| g.y_advance == 0 && g.x_offset == 0 && g.y_offset == 0)
        );
    }

    #[test]
    fn should_map_unmapped_chars_to_notdef_with_its_own_advance() {
        // 'Z' is not in the test font's cmap: it must map to glyph 0 and
        // carry .notdef's advance (300), distinguishing "mapped to .notdef"
        // from "metrics missing".
        let glyphs = ltr("AZ");
        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].glyph_id, 1);
        assert_eq!(glyphs[1].glyph_id, 0);
        assert_eq!(glyphs[1].x_advance, 300);
        assert_eq!(glyphs[1].cluster, 1);
    }

    #[test]
    fn should_use_utf8_byte_offsets_as_clusters_for_multibyte_chars() {
        // 'ä' (U+00E4) occupies two UTF-8 bytes: the next glyph's cluster
        // must be 2, not 1.
        let glyphs = ltr("äB");
        assert_eq!(
            glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>(),
            vec![4, 2]
        );
        assert_eq!(
            glyphs.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![0, 2]
        );
        assert_eq!(
            glyphs.iter().map(|g| g.x_advance).collect::<Vec<_>>(),
            vec![550, 600]
        );
    }

    #[test]
    fn should_shape_empty_text_to_empty_vec() {
        let glyphs = ltr("");
        assert!(glyphs.is_empty());
    }

    #[test]
    fn should_error_on_invalid_font_data() {
        let result = shape(b"definitely not a font", 0, "A", TextDirection::LeftToRight);
        assert_eq!(result, Err(ShapeError::InvalidFont));
    }

    #[test]
    fn should_error_on_out_of_range_face_index() {
        // The test font is a single-face font: index 1 must fail.
        let result = shape(TEST_FONT, 1, "A", TextDirection::LeftToRight);
        assert_eq!(result, Err(ShapeError::InvalidFont));
    }

    #[test]
    fn should_report_horizontal_only_for_horizontal_directions() {
        // v0 bidi/line-breaking support (D31): horizontal directions qualify;
        // vertical ones do not.
        assert!(TextDirection::LeftToRight.is_horizontal());
        assert!(TextDirection::RightToLeft.is_horizontal());
        assert!(!TextDirection::TopToBottom.is_horizontal());
        assert!(!TextDirection::BottomToTop.is_horizontal());
    }

    #[test]
    fn should_reverse_output_for_backward_directions() {
        // rustybuzz follows HarfBuzz semantics: shape natively, then reverse
        // the whole buffer for backward directions (clusters and advances
        // travel with their glyph). Full UBA run segmentation stays in our
        // bidi layer; this pins what the shaper guarantees per run (D28).
        let rtl =
            shape(TEST_FONT, 0, "ABC", TextDirection::RightToLeft).expect("test font must shape");
        assert_eq!(
            rtl.iter().map(|g| g.glyph_id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(
            rtl.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
        assert_eq!(
            rtl.iter().map(|g| g.x_advance).collect::<Vec<_>>(),
            vec![700, 600, 500]
        );
    }
}
