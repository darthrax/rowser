//! Greedy line breaking over shaped bidi runs (docs/decisions.md D6, D28,
//! D30, D31).
//!
//! This is the layout half of the text stack: [`crate::bidi`] segments text
//! into directional runs, [`crate::shaping`] shapes each run (visual order
//! within a run), and this module turns the shaped runs into positioned
//! line boxes: break opportunities, greedy wrapping, and start-aligned
//! placement for both base directions.
//!
//! # v0 semantics pinned by D31
//!
//! - **Break opportunities:** whitespace characters ([`char::is_whitespace`])
//!   only — no UAX #14 line-breaking properties, no hyphenation. Text
//!   alignment is `start` only (no justification).
//! - **Units:** each run's text is tiled into words (maximal non-whitespace
//!   ranges) and separators (maximal whitespace ranges); shaped glyphs join
//!   the unit whose byte range contains their cluster (clusters are adjusted
//!   to full-text offsets in the output). Shaping happens per run, so shaping
//!   context is preserved across words within a run.
//! - **Greedy wrap:** a word joins the current line when it plus its pending
//!   separator fits within `max_width_px`; otherwise a new line starts. The
//!   first word of a paragraph is placed even when it overflows (forced
//!   break), and trailing/leading separators are dropped (CSS collapses
//!   leading whitespace and does not render trailing spaces at a line end).
//! - **Placement:** run blocks keep logical order; for a LTR base they are
//!   laid out left-to-right from the line box's left edge, for an RTL base
//!   right-to-left from its right edge (start-aligned, i.e. CSS
//!   `text-align: start`). Within a block, glyphs are placed left-to-right
//!   with float pen accumulation (D30), because the shaper already emits
//!   visual order for backward runs (D28).
//! - **Positions:** [`PlacedGlyph::x_px`] is the pen position at the glyph's
//!   advance point, relative to the line box's left edge. Rasterizer
//!   placement offsets (D29) and the blit destination floor (D30) stay the
//!   caller's job; shaped `x_offset`/`y_offset` (mark positioning) are not
//!   applied in v0 (the fixture font has no GPOS; complex-script positioning
//!   is tier-2 polish per D6).
//! - **Line height:** `(ascent - descent + line_gap) × size_px /
//!   units_per_em` (D30 metrics, font units y up; `descent` is negative).
//! - **Validation:** `size_px` must be positive and finite; `max_width_px`
//!   must be positive (infinite means "no wrapping"); only horizontal base
//!   directions are supported (vertical writing modes are a later
//!   refinement).

use std::fmt;

use crate::bidi::bidi_runs;
use crate::metrics::{MetricsError, font_metrics};
use crate::shaping::{ShapeError, ShapedGlyph, TextDirection, shape};

/// One positioned glyph: the shaped glyph plus its pen x position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    /// The shaped glyph (visual order within its run; `cluster` is the
    /// UTF-8 byte offset into the **full input text**, adjusted for the run).
    pub glyph: ShapedGlyph,
    /// Pen x at the glyph's advance point, in px, relative to the line
    /// box's left edge (see the module docs for the blit contract).
    pub x_px: f32,
}

/// One laid-out line: positioned glyphs plus the line's advance width.
///
/// [`LineBox::glyphs`] is in **logical** order (units as assembled; glyphs
/// within a unit in shaped order); each [`PlacedGlyph::x_px`] is the
/// authoritative screen-space position (line-box relative), so consumers
/// need not care about the vector order.
#[derive(Clone, Debug, PartialEq)]
pub struct LineBox {
    /// Positioned glyphs, in logical order (module docs).
    pub glyphs: Vec<PlacedGlyph>,
    /// Total advance width of the line's content in px (separators that fit
    /// between words count; dropped trailing/leading separators do not).
    pub width_px: f32,
}

/// A laid-out paragraph: its lines plus the uniform line height.
///
/// Callers stack lines by advancing the baseline by [`Paragraph::line_height_px`]
/// per line (the first baseline placement is the caller's choice).
#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    /// Laid-out lines, in logical order (empty text produces no lines).
    pub lines: Vec<LineBox>,
    /// Line height in px: `(ascent - descent + line_gap) × size_px /
    /// units_per_em` (module docs).
    pub line_height_px: f32,
}

/// Errors returned by [`layout_lines`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// The shaping seam rejected the font data or face index.
    Shape(ShapeError),
    /// The metrics seam rejected the font data or face index.
    Metrics(MetricsError),
    /// The base direction is vertical; v0 line breaking is horizontal-only.
    UnsupportedDirection,
    /// `size_px` is not positive and finite.
    InvalidSize,
    /// `max_width_px` is not positive (NaN, zero, or negative).
    InvalidWidth,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::Shape(err) => write!(f, "text shaping failed: {err}"),
            LayoutError::Metrics(err) => write!(f, "font metrics failed: {err}"),
            LayoutError::UnsupportedDirection => {
                write!(
                    f,
                    "vertical writing modes are not supported by line breaking (v0)"
                )
            }
            LayoutError::InvalidSize => {
                write!(f, "font size in px must be positive and finite")
            }
            LayoutError::InvalidWidth => write!(f, "max line width in px must be positive"),
        }
    }
}

impl std::error::Error for LayoutError {}

impl From<ShapeError> for LayoutError {
    fn from(err: ShapeError) -> Self {
        LayoutError::Shape(err)
    }
}

impl From<MetricsError> for LayoutError {
    fn from(err: MetricsError) -> Self {
        LayoutError::Metrics(err)
    }
}

/// Lays out `text` into line boxes at `size_px` em within `max_width_px`
/// (module docs, D31).
///
/// Pipeline: [`crate::bidi_runs`] segments the text for `base_direction`;
/// each run is shaped with its own direction via [`crate::shape`] (visual
/// order within the run); runs are split into word/separator units at
/// whitespace; a greedy wrap assembles lines; blocks are placed
/// start-aligned per the base direction. Font metrics come from
/// [`crate::font_metrics`] (D30) and drive the advance conversion
/// (`font_units × size_px / units_per_em`) and [`Paragraph::line_height_px`].
///
/// # Example
///
/// ```
/// # fn main() -> Result<(), rowser_text::LayoutError> {
/// let font = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
/// let paragraph = rowser_text::layout_lines(
///     font,
///     0,
///     "ABC",
///     rowser_text::TextDirection::LeftToRight,
///     50.0,
///     200.0,
/// )?;
/// assert_eq!(paragraph.lines.len(), 1);
/// assert_eq!(paragraph.lines[0].width_px, 90.0);
/// assert_eq!(paragraph.line_height_px, 50.0);
/// # Ok(())
/// # }
/// ```
pub fn layout_lines(
    font_data: &[u8],
    face_index: u32,
    text: &str,
    base_direction: TextDirection,
    size_px: f32,
    max_width_px: f32,
) -> Result<Paragraph, LayoutError> {
    // Validation first (pinned order: direction → dims → metrics → shape).
    if !base_direction.is_horizontal() {
        return Err(LayoutError::UnsupportedDirection);
    }
    if !size_px.is_finite() || size_px <= 0.0 {
        return Err(LayoutError::InvalidSize);
    }
    if max_width_px.is_nan() || max_width_px <= 0.0 {
        return Err(LayoutError::InvalidWidth);
    }

    let metrics = font_metrics(font_data, face_index)?;
    let upem = metrics.units_per_em;
    let line_height_px = (metrics.height() + metrics.line_gap) * size_px / upem;

    // Segment, shape each run with its own direction, and split the runs
    // into word/separator units (module docs).
    let mut units: Vec<FlatUnit> = Vec::new();
    for run in bidi_runs(text, base_direction) {
        let run_text = &text[run.start..run.end];
        let shaped = shape(font_data, face_index, run_text, run.direction)?;
        units.extend(split_units(run_text, &shaped, size_px, upem, run.start));
    }

    // Greedy wrap: a word joins the current line when it plus its pending
    // separator fits; the paragraph's first word is placed even when it
    // overflows (forced break); leading/trailing separators are dropped.
    let mut lines: Vec<Vec<FlatUnit>> = Vec::new();
    let mut current: Vec<FlatUnit> = Vec::new();
    let mut current_width = 0.0;
    let mut pending_separator: Option<FlatUnit> = None;

    for unit in units {
        if unit.is_separator {
            pending_separator = Some(unit);
            continue;
        }
        if current.is_empty() {
            // Leading separator at the paragraph/line start: dropped.
            pending_separator = None;
            current_width = unit.width_px;
            current.push(unit);
            continue;
        }
        let separator_width = pending_separator.as_ref().map_or(0.0, |s| s.width_px);
        if current_width + separator_width + unit.width_px <= max_width_px {
            if let Some(separator) = pending_separator.take() {
                current_width += separator.width_px;
                current.push(separator);
            }
            current_width += unit.width_px;
            current.push(unit);
        } else {
            lines.push(std::mem::take(&mut current));
            pending_separator = None;
            current_width = unit.width_px;
            current.push(unit);
        }
    }
    if !current.is_empty() {
        // Trailing pending separator: dropped (not rendered at line end).
        lines.push(current);
    }

    // Place each line's blocks start-aligned per the base direction; glyphs
    // within a block accumulate left-to-right (shaper visual order, D30).
    let mut placed_lines = Vec::with_capacity(lines.len());
    for line_units in lines {
        let width_px: f32 = line_units.iter().map(|u| u.width_px).sum();
        let mut glyphs = Vec::new();
        if base_direction == TextDirection::RightToLeft {
            // Blocks keep logical order placed right-to-left; the content
            // aligns to the line's right edge (text-align: start for RTL).
            // Infinite max width: the line box shrinks to the content.
            let mut right_edge = if max_width_px.is_finite() {
                max_width_px
            } else {
                width_px
            };
            for unit in &line_units {
                let block_x = right_edge - unit.width_px;
                push_block_glyphs(&mut glyphs, unit, block_x);
                right_edge = block_x;
            }
        } else {
            let mut left_edge = 0.0;
            for unit in &line_units {
                push_block_glyphs(&mut glyphs, unit, left_edge);
                left_edge += unit.width_px;
            }
        }
        placed_lines.push(LineBox { glyphs, width_px });
    }

    Ok(Paragraph {
        lines: placed_lines,
        line_height_px,
    })
}

/// Appends a unit's glyphs to `glyphs`, placing them left-to-right from
/// `block_x` with float pen accumulation (D30).
fn push_block_glyphs(glyphs: &mut Vec<PlacedGlyph>, unit: &FlatUnit, block_x: f32) {
    let mut pen = block_x;
    for (glyph, advance_px) in &unit.glyphs {
        glyphs.push(PlacedGlyph {
            glyph: *glyph,
            x_px: pen,
        });
        pen += *advance_px;
    }
}

/// Tiles `run_text` into word/separator units at whitespace and assigns the
/// run's shaped glyphs to them by cluster containment (module docs).
///
/// Clusters in the output are adjusted to full-text offsets (`run_start`
/// added); advances use the D30 conversion `font_units × size_px /
/// units_per_em`.
fn split_units(
    run_text: &str,
    shaped: &[ShapedGlyph],
    size_px: f32,
    upem: f32,
    run_start: usize,
) -> Vec<FlatUnit> {
    // Tile the run text: maximal whitespace (separator) and non-whitespace
    // (word) ranges; char boundaries keep the byte ranges slice-safe.
    let mut ranges: Vec<(usize, usize, bool)> = Vec::new();
    for (idx, ch) in run_text.char_indices() {
        let is_separator = ch.is_whitespace();
        match ranges.last_mut() {
            Some(last) if last.2 == is_separator => last.1 = idx + ch.len_utf8(),
            _ => ranges.push((idx, idx + ch.len_utf8(), is_separator)),
        }
    }

    ranges
        .into_iter()
        .map(|(start, end, is_separator)| {
            let mut glyphs = Vec::new();
            let mut width_px = 0.0;
            for glyph in shaped {
                // A glyph joins the unit whose byte range contains its
                // cluster. rustybuzz's cluster contract (UTF-8 byte offset
                // of the source grapheme, shaping.rs) guarantees every
                // cluster falls inside exactly one tiled range.
                if (start..end).contains(&(glyph.cluster as usize)) {
                    let advance_px = glyph.x_advance as f32 * size_px / upem;
                    width_px += advance_px;
                    glyphs.push((
                        ShapedGlyph {
                            cluster: glyph.cluster + run_start as u32,
                            ..*glyph
                        },
                        advance_px,
                    ));
                }
            }
            FlatUnit {
                width_px,
                is_separator,
                glyphs,
            }
        })
        .collect()
}

/// One word or separator unit of a run, with precomputed pixel advances
/// (internal; see the module docs).
struct FlatUnit {
    /// Total advance width in px (float accumulation of per-glyph advances,
    /// D30).
    width_px: f32,
    /// Whether the unit is a whitespace separator (break opportunity).
    is_separator: bool,
    /// Glyphs in shaped order with their pixel advances; clusters are
    /// adjusted to full-text offsets.
    glyphs: Vec<(ShapedGlyph, f32)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed deterministic test font (see
    /// `fixtures/fonts/generate_test_font.py`). Embedded at compile time:
    /// unit tests stay IO-free and host-independent.
    const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

    const LTR: TextDirection = TextDirection::LeftToRight;
    const RTL: TextDirection = TextDirection::RightToLeft;

    /// Layout at 50 px em (k = 0.05: advances are exact in binary —
    /// A=25, B=30, C=35, ä=27.5, space=.notdef=15).
    fn layout(text: &str, base: TextDirection, max_width: f32) -> Paragraph {
        layout_lines(TEST_FONT, 0, text, base, 50.0, max_width).expect("test font must lay out")
    }

    /// (glyph id, cluster, x_px) of a line's glyphs.
    fn positions(line: &LineBox) -> Vec<(u32, u32, f32)> {
        line.glyphs
            .iter()
            .map(|g| (g.glyph.glyph_id, g.glyph.cluster, g.x_px))
            .collect()
    }

    #[test]
    fn should_place_a_single_line_when_text_fits() {
        let paragraph = layout("ABC", LTR, 200.0);
        assert_eq!(paragraph.lines.len(), 1);
        let line = &paragraph.lines[0];
        assert_eq!(line.width_px, 90.0); // 25 + 30 + 35
        assert_eq!(
            positions(line),
            vec![(1, 0, 0.0), (2, 1, 25.0), (3, 2, 55.0)]
        );
    }

    #[test]
    fn should_wrap_at_whitespace_when_the_line_is_full() {
        // Units: ABC(90) sp(15) ä(27.5) sp(15) ABC(90), max 140.
        // L1: 90 + 15 + 27.5 = 132.5 fits; next word 132.5 + 15 + 90 > 140.
        let paragraph = layout("ABC ä ABC", LTR, 140.0);
        assert_eq!(paragraph.lines.len(), 2);
        assert_eq!(paragraph.lines[0].width_px, 132.5);
        assert_eq!(
            positions(&paragraph.lines[0]),
            vec![
                (1, 0, 0.0),   // A
                (2, 1, 25.0),  // B
                (3, 2, 55.0),  // C
                (0, 3, 90.0),  // space (.notdef, byte 3)
                (4, 4, 105.0)  // ä (byte 4, 2-byte UTF-8)
            ]
        );
        assert_eq!(paragraph.lines[1].width_px, 90.0);
        assert_eq!(
            positions(&paragraph.lines[1]),
            vec![(1, 7, 0.0), (2, 8, 25.0), (3, 9, 55.0)]
        );
    }

    #[test]
    fn should_drop_trailing_whitespace_at_line_end() {
        // The trailing space is a pending separator with no following word:
        // dropped (CSS does not render trailing spaces at a line end).
        let paragraph = layout("ABC ", LTR, 200.0);
        assert_eq!(paragraph.lines.len(), 1);
        assert_eq!(paragraph.lines[0].width_px, 90.0);
        assert_eq!(positions(&paragraph.lines[0]).len(), 3);
    }

    #[test]
    fn should_drop_leading_whitespace_at_the_start_of_a_line() {
        // Leading whitespace at the paragraph start is collapsed away.
        let paragraph = layout(" ABC", LTR, 200.0);
        assert_eq!(paragraph.lines.len(), 1);
        assert_eq!(paragraph.lines[0].width_px, 90.0);
        assert_eq!(
            positions(&paragraph.lines[0]),
            vec![(1, 1, 0.0), (2, 2, 25.0), (3, 3, 55.0)]
        );
    }

    #[test]
    fn should_put_an_oversized_word_alone_on_each_line() {
        // "ABC" (90) overflows max 60: forced break places it alone; the
        // next word cannot fit after it either.
        let paragraph = layout("ABC ABC", LTR, 60.0);
        assert_eq!(paragraph.lines.len(), 2);
        assert_eq!(paragraph.lines[0].width_px, 90.0);
        assert_eq!(paragraph.lines[1].width_px, 90.0);
    }

    #[test]
    fn should_align_rtl_base_content_to_the_right_edge() {
        // Base RTL: the single LTR run is one block, start-aligned to the
        // line's right edge (text-align: start for RTL).
        let paragraph = layout("ABC", RTL, 200.0);
        assert_eq!(paragraph.lines.len(), 1);
        let line = &paragraph.lines[0];
        assert_eq!(line.width_px, 90.0);
        assert_eq!(
            positions(line),
            vec![(1, 0, 110.0), (2, 1, 135.0), (3, 2, 165.0)]
        );
    }

    #[test]
    fn should_order_blocks_right_to_left_for_rtl_base() {
        // Base RTL "ABC שלום": runs [ABC (LTR), " שלום" (RTL)]. Blocks keep
        // logical order placed right-to-left: ABC rightmost [210, 300), the
        // RTL run's block to its left. Within the RTL block the shaper's
        // visual order applies (reversed logical), clusters adjusted to
        // full-text offsets.
        let paragraph = layout("ABC שלום", RTL, 300.0);
        assert_eq!(paragraph.lines.len(), 1);
        let line = &paragraph.lines[0];
        // ABC block 90 + " שלום" block (5 × .notdef × 15) = 90 + 75 = 165.
        assert_eq!(line.width_px, 165.0);
        // Logical order of the assembled units: ABC (its own LTR run), then
        // the RTL run's units — separator first (" שלום" starts with the
        // space), then the word. Blocks are placed right-to-left: ABC
        // [210, 300), space [195, 210), word [135, 195). Within the word
        // block the shaper's visual order applies (whole-buffer reversal,
        // D28: ם ו ל ש); all glyphs are .notdef (glyph 0) in the fixture.
        // Clusters are full-text byte offsets (run starts at 3; Hebrew chars
        // are 2-byte UTF-8).
        assert_eq!(
            positions(line),
            vec![
                (1, 0, 210.0),  // A (ABC block, rightmost)
                (2, 1, 235.0),  // B
                (3, 2, 265.0),  // C
                (0, 3, 195.0),  // space (own block between ABC and שלום)
                (0, 10, 135.0), // ם (final mem, offset 10)
                (0, 8, 150.0),  // ו (offset 8)
                (0, 6, 165.0),  // ל (offset 6)
                (0, 4, 180.0),  // ש (offset 4)
            ]
        );
    }

    #[test]
    fn should_report_line_height_from_font_metrics() {
        // (ascent - descent + line_gap) × size / upem = 1000 × 50 / 1000.
        assert_eq!(layout("ABC", LTR, 200.0).line_height_px, 50.0);
        let paragraph = layout_lines(TEST_FONT, 0, "ABC", LTR, 64.0, 200.0).expect("must lay out");
        assert_eq!(paragraph.line_height_px, 64.0);
    }

    #[test]
    fn should_return_no_lines_for_empty_text() {
        let paragraph = layout("", LTR, 200.0);
        assert!(paragraph.lines.is_empty());
        assert_eq!(paragraph.line_height_px, 50.0);
    }

    #[test]
    fn should_return_no_lines_for_whitespace_only_text() {
        // No words means no line boxes (v0: whitespace-only text produces
        // nothing).
        let paragraph = layout("   ", LTR, 200.0);
        assert!(paragraph.lines.is_empty());
    }

    #[test]
    fn should_reject_non_positive_or_non_finite_size() {
        for size in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                layout_lines(TEST_FONT, 0, "ABC", LTR, size, 200.0),
                Err(LayoutError::InvalidSize),
                "size {size} must be rejected"
            );
        }
    }

    #[test]
    fn should_reject_non_positive_width_but_accept_infinite_width() {
        for width in [0.0, -5.0, f32::NAN] {
            assert_eq!(
                layout_lines(TEST_FONT, 0, "ABC", LTR, 50.0, width),
                Err(LayoutError::InvalidWidth),
                "width {width} must be rejected"
            );
        }
        // Infinite width means "no wrapping": everything fits on one line.
        let paragraph = layout_lines(TEST_FONT, 0, "ABC ä ABC", LTR, 50.0, f32::INFINITY)
            .expect("infinite width must lay out");
        assert_eq!(paragraph.lines.len(), 1);
        assert_eq!(paragraph.lines[0].width_px, 237.5);
    }

    #[test]
    fn should_reject_vertical_base_direction() {
        for base in [TextDirection::TopToBottom, TextDirection::BottomToTop] {
            assert_eq!(
                layout_lines(TEST_FONT, 0, "ABC", base, 50.0, 200.0),
                Err(LayoutError::UnsupportedDirection),
                "{base:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_report_invalid_font_as_metrics_error() {
        // Metrics are read before shaping (pinned order: direction → dims →
        // metrics → shape), so an invalid font surfaces as Metrics.
        assert_eq!(
            layout_lines(b"definitely not a font", 0, "ABC", LTR, 50.0, 200.0),
            Err(LayoutError::Metrics(MetricsError::InvalidFont))
        );
    }

    #[test]
    fn should_display_meaningful_message_per_variant() {
        let cases = [
            (LayoutError::Shape(ShapeError::InvalidFont), "shaping"),
            (LayoutError::Metrics(MetricsError::InvalidFont), "metrics"),
            (LayoutError::UnsupportedDirection, "vertical"),
            (LayoutError::InvalidSize, "size"),
            (LayoutError::InvalidWidth, "width"),
        ];
        for (err, keyword) in cases {
            let message = err.to_string();
            assert!(
                message.to_lowercase().contains(keyword),
                "{err:?} message {message:?} must mention {keyword:?}"
            );
        }
    }
}
