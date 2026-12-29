//! Placeholder "styled page" display list for the headless screenshot gate
//! (docs/decisions.md D24). Until Phase 2 produces real content, this fixed
//! list exercises the paint pipeline deterministically at any canvas size:
//! layered fills plus a wrapped real-text paragraph rendered through the
//! `rowser-text` pipeline (bidi segmentation → shaping → metrics → line
//! breaking → rasterization → glyph blit, D28/D30/D31) from the committed
//! deterministic fixture font, so the verify.sh reference check
//! (byte-compared PNG) covers real wrapped glyph rendering
//! machine-independently (D30).

use rowser_render::{Color, DisplayList, GlyphBitmap, PaintOp, Rect};
use rowser_text::{TextDirection, layout_lines, rasterize_glyph};

/// Fixed canvas width of the placeholder page (headless screenshot gate,
/// docs/decisions.md D24, and the windowed mode, D26).
pub(crate) const SAMPLE_WIDTH: u32 = 640;
/// Fixed canvas height of the placeholder page (D24, D26).
pub(crate) const SAMPLE_HEIGHT: u32 = 360;

/// The committed deterministic fixture font (D28 test-font policy):
/// compile-time embed keeps the sample page hermetic and the screenshot
/// reference machine-independent (D30). Shared with the real-content
/// render path (D35), which must stay machine-independent too.
pub(crate) const SAMPLE_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

/// Text of the sample page's real text paragraph (the fixture maps A/B/C/ä
/// only). It wraps to three lines in the sample line box (see the tests).
const SAMPLE_TEXT: &str = "ABC ä ABC ä ABC";
/// Em size of the sample text in px (D29: CSS `font-size` semantics).
const SAMPLE_TEXT_SIZE_PX: f32 = 64.0;
/// Line box left edge of the sample paragraph (the first glyph's pen x).
const SAMPLE_TEXT_PEN_X: f32 = 200.0;
/// Max line width of the sample paragraph in px (D31: greedy wrap).
const SAMPLE_TEXT_MAX_WIDTH_PX: f32 = 300.0;
/// Baseline y of the sample paragraph's first line (screen y down).
const SAMPLE_TEXT_BASELINE_Y: i32 = 100;
/// Ink color of the sample text (continues the placeholder palette).
const SAMPLE_TEXT_COLOR: Color = Color::new(90, 90, 90, 255);

/// Builds the placeholder page at `width` x `height`.
///
/// Layout: white background, a blue header bar across the top, a light-gray
/// sidebar on the left, and a wrapped real text paragraph in the content
/// area.
/// Parts that would collapse to zero size on tiny canvases are skipped for
/// the fills, so every emitted rect is non-empty and inside the canvas;
/// glyph blits off tiny canvases are clipped by the rasterizer.
pub(crate) fn sample_page(width: u32, height: u32) -> DisplayList {
    let mut list = DisplayList::new();
    list.push(PaintOp::Clear {
        color: Color::WHITE,
    });

    // Header bar: the top eighth of the canvas, full width.
    let header_h = height / 8;
    push_fill(
        &mut list,
        Rect::new(0, 0, width, header_h),
        Color::new(31, 111, 235, 255),
    );

    // Sidebar: the left quarter of the body, below the header.
    let sidebar_w = width / 4;
    let body_y = header_h;
    let body_h = height - header_h;
    push_fill(
        &mut list,
        Rect::new(0, body_y as i32, sidebar_w, body_h),
        Color::new(235, 235, 235, 255),
    );

    // The real text paragraph (D30/D31).
    push_sample_text(&mut list);
    list
}

/// Lays out the sample paragraph and rasterizes/blits its glyphs.
///
/// Line breaking and pen accumulation live in [`layout_lines`] (D31: D30
/// float pens, D28 advance conversion); this glue only stacks the lines by
/// the uniform line height and applies the blit contract: destination
/// `floor(line-box x + pen + pixel_offset)`, baseline per line (D29/D30).
/// Fixture-font failures panic loudly: the committed font is deterministic,
/// and a silent skip would break the byte-compared reference without a trace.
fn push_sample_text(list: &mut DisplayList) {
    let paragraph = layout_lines(
        SAMPLE_FONT,
        0,
        SAMPLE_TEXT,
        TextDirection::LeftToRight,
        SAMPLE_TEXT_SIZE_PX,
        SAMPLE_TEXT_MAX_WIDTH_PX,
    )
    .expect("committed test font must lay out");
    for (index, line) in paragraph.lines.iter().enumerate() {
        // Stack lines by the uniform line height; the fixture's 64 px em
        // gives an exact 64.0 px line height, so baselines stay integral.
        let baseline_y = SAMPLE_TEXT_BASELINE_Y + index as i32 * paragraph.line_height_px as i32;
        for placed in &line.glyphs {
            let raster =
                rasterize_glyph(SAMPLE_FONT, 0, placed.glyph.glyph_id, SAMPLE_TEXT_SIZE_PX)
                    .expect("committed test font must rasterize");
            if raster.width > 0 && raster.height > 0 {
                let bitmap = GlyphBitmap::new(raster.coverage, raster.width, raster.height)
                    .expect("rasterizer coverage length invariant");
                let x = (SAMPLE_TEXT_PEN_X + placed.x_px + raster.left as f32).floor() as i32;
                let y = baseline_y + raster.top;
                list.push(PaintOp::DrawGlyph {
                    bitmap,
                    x,
                    y,
                    color: SAMPLE_TEXT_COLOR,
                });
            }
        }
    }
}

/// Appends a [`PaintOp::FillRect`] unless `rect` is empty.
fn push_fill(list: &mut DisplayList, rect: Rect, color: Color) {
    if !rect.is_empty() {
        list.push(PaintOp::FillRect { rect, color });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_render::{Framebuffer, PaintOp};

    /// Whether a rect lies fully inside a `width` x `height` canvas.
    fn in_canvas(rect: &Rect, width: u32, height: u32) -> bool {
        rect.x >= 0
            && rect.y >= 0
            && u32::try_from(rect.x).is_ok_and(|x| x + rect.width <= width)
            && u32::try_from(rect.y).is_ok_and(|y| y + rect.height <= height)
    }

    #[test]
    fn should_start_sample_page_with_white_clear() {
        let list = sample_page(640, 360);
        assert_eq!(
            list.ops().first(),
            Some(&PaintOp::Clear {
                color: Color::WHITE
            })
        );
    }

    #[test]
    fn should_emit_only_non_empty_rects_inside_the_canvas() {
        for (width, height) in [(640, 360), (8, 4), (1, 1), (200, 100)] {
            let list = sample_page(width, height);
            for op in list.ops() {
                if let PaintOp::FillRect { rect, .. } = *op {
                    assert!(!rect.is_empty(), "empty rect at {width}x{height}");
                    assert!(
                        in_canvas(&rect, width, height),
                        "rect {rect:?} outside {width}x{height}"
                    );
                }
            }
        }
    }

    #[test]
    fn should_paint_background_header_sidebar_and_real_text_glyphs() {
        // 640x360: clear + header + sidebar + eleven glyph blits ("ABC ä"
        // ×2 wrapped lines plus "ABC"); the four space glyphs rasterize to
        // empty bitmaps and are skipped (D29).
        let list = sample_page(640, 360);
        assert_eq!(list.len(), 14);
        // The header bar must actually cover the top of the canvas.
        let header = &list.ops()[1];
        match header {
            PaintOp::FillRect { rect, color } => {
                assert_eq!(color, &Color::new(31, 111, 235, 255));
                assert_eq!((rect.x, rect.y, rect.width), (0, 0, 640));
            }
            other => panic!("expected a FillRect header, got {other:?}"),
        }
        // The wrapped paragraph (D31): "ABC ä ABC ä ABC" @ 64 px em in a
        // 300 px line box at pen x 200 wraps to "ABC ä" / "ABC ä" / "ABC"
        // (line width 169.6 / 169.6 / 115.2; the next word would need
        // 304 > 300). Fixture metrics (upem 1000; ink bbox (50,0)-(450,700)
        // y-up) give k = 0.064: advances 32.0/38.4/44.8/35.2/19.2 px;
        // ink per glyph left = 3, top = -45, bitmap 26x45. Baselines
        // 100/164/228 (line height 64.0) => blit y 55/119/183; dest x =
        // floor(200 + pen + 3): 203/235/273 for A/B/C, 337 for ä
        // (pen 134.4).
        let expected = [
            // Line 1: "ABC ä".
            (203, 55),
            (235, 55),
            (273, 55),
            (337, 55),
            // Line 2: "ABC ä".
            (203, 119),
            (235, 119),
            (273, 119),
            (337, 119),
            // Line 3: "ABC".
            (203, 183),
            (235, 183),
            (273, 183),
        ];
        assert_eq!(expected.len(), 11);
        for (op, (x, y)) in list.ops()[3..].iter().zip(expected) {
            match op {
                PaintOp::DrawGlyph {
                    bitmap,
                    x: op_x,
                    y: op_y,
                    color,
                } => {
                    assert_eq!((*op_x, *op_y), (x, y));
                    assert_eq!((bitmap.width(), bitmap.height()), (26, 45));
                    assert_eq!(color, &Color::new(90, 90, 90, 255));
                }
                other => panic!("expected a DrawGlyph op, got {other:?}"),
            }
        }
    }

    #[test]
    fn should_render_glyph_ink_pixels_at_derived_positions() {
        let mut fb = Framebuffer::new(640, 360);
        sample_page(640, 360).rasterize(&mut fb);
        // Interior of the 'A' on line 1 (blit at (203, 55), row 1 col 1):
        // full coverage => exact ink over white.
        assert_eq!(fb.pixel(204, 56), Some(Color::new(90, 90, 90, 255)));
        // Corner (row 0, col 0) of the same blit: coverage 0.8 x 0.8 = 0.64
        // => round(163.2) = 163; ink (90,90,90) alpha 163 over white =>
        // (149,149,149,255) by the D23 truncating math.
        assert_eq!(fb.pixel(203, 55), Some(Color::new(149, 149, 149, 255)));
        // The space between "ABC" and "ä" on line 1 (pen 115.2 => screen
        // x [315.2, 334.4)) rasterizes to an empty bitmap: untouched white.
        assert_eq!(fb.pixel(320, 60), Some(Color::WHITE));
        // Right of the last ink on line 1 (ä covers 337..363): untouched.
        assert_eq!(fb.pixel(380, 60), Some(Color::WHITE));
        // Lines 2 and 3 carry ink at their own baselines.
        assert_eq!(fb.pixel(204, 120), Some(Color::new(90, 90, 90, 255)));
        assert_eq!(fb.pixel(204, 184), Some(Color::new(90, 90, 90, 255)));
        // The far content area: untouched white.
        assert_eq!(fb.pixel(500, 300), Some(Color::WHITE));
    }

    #[test]
    fn should_be_deterministic_for_identical_dimensions() {
        assert_eq!(sample_page(640, 360).ops(), sample_page(640, 360).ops());
    }
}
