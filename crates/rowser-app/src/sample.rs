//! Placeholder "styled page" display list for the headless screenshot gate
//! (docs/decisions.md D24). Until Phase 2 produces real content, this fixed
//! list exercises the paint pipeline deterministically at any canvas size:
//! layered fills plus a real text line rendered through the `rowser-text`
//! pipeline (shaping → metrics → rasterization → glyph blit, D28/D29/D30)
//! from the committed deterministic fixture font, so the verify.sh reference
//! check (byte-compared PNG) covers real glyph rendering machine-
//! independently (D30).

use rowser_render::{Color, DisplayList, GlyphBitmap, PaintOp, Rect};
use rowser_text::{TextDirection, font_metrics, rasterize_glyph, shape};

/// Fixed canvas width of the placeholder page (headless screenshot gate,
/// docs/decisions.md D24, and the windowed mode, D26).
pub(crate) const SAMPLE_WIDTH: u32 = 640;
/// Fixed canvas height of the placeholder page (D24, D26).
pub(crate) const SAMPLE_HEIGHT: u32 = 360;

/// The committed deterministic fixture font (D28 test-font policy):
/// compile-time embed keeps the sample page hermetic and the screenshot
/// reference machine-independent (D30).
const SAMPLE_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

/// Text of the sample page's real text line (the fixture maps A/B/C/ä only).
const SAMPLE_TEXT: &str = "ABC";
/// Em size of the sample text line in px (D29: CSS `font-size` semantics).
const SAMPLE_TEXT_SIZE_PX: f32 = 64.0;
/// Pen origin x of the sample text line (the first glyph's advance point).
const SAMPLE_TEXT_PEN_X: f32 = 200.0;
/// Baseline y of the sample text line (screen y down).
const SAMPLE_TEXT_BASELINE_Y: i32 = 220;
/// Ink color of the sample text (continues the placeholder palette).
const SAMPLE_TEXT_COLOR: Color = Color::new(90, 90, 90, 255);

/// Builds the placeholder page at `width` x `height`.
///
/// Layout: white background, a blue header bar across the top, a light-gray
/// sidebar on the left, and one real text line ("ABC") in the content area.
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

    // The real text line (D30).
    push_sample_text(&mut list);
    list
}

/// Shapes, metrics-converts, rasterizes, and blits the sample text line.
///
/// Pen policy (D30): float pen accumulation of
/// `advance_px = font_units × size_px / units_per_em` (D28 conversion);
/// each blit destination floors the pen plus the glyph's pixel offsets
/// (D29: no subpixel positioning in v0). Fixture-font failures panic
/// loudly: the committed font is deterministic, and a silent skip would
/// break the byte-compared reference without a trace.
fn push_sample_text(list: &mut DisplayList) {
    let glyphs = shape(SAMPLE_FONT, 0, SAMPLE_TEXT, TextDirection::LeftToRight)
        .expect("committed test font must shape");
    let metrics = font_metrics(SAMPLE_FONT, 0).expect("committed test font must report metrics");
    let mut pen_x = SAMPLE_TEXT_PEN_X;
    for glyph in glyphs {
        let advance_px = glyph.x_advance as f32 * SAMPLE_TEXT_SIZE_PX / metrics.units_per_em;
        let raster = rasterize_glyph(SAMPLE_FONT, 0, glyph.glyph_id, SAMPLE_TEXT_SIZE_PX)
            .expect("committed test font must rasterize");
        if raster.width > 0 && raster.height > 0 {
            let bitmap = GlyphBitmap::new(raster.coverage, raster.width, raster.height)
                .expect("rasterizer coverage length invariant");
            let x = (pen_x + raster.left as f32).floor() as i32;
            let y = SAMPLE_TEXT_BASELINE_Y + raster.top;
            list.push(PaintOp::DrawGlyph {
                bitmap,
                x,
                y,
                color: SAMPLE_TEXT_COLOR,
            });
        }
        pen_x += advance_px;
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
        // 640x360: clear + header + sidebar + three glyph blits ("ABC").
        let list = sample_page(640, 360);
        assert_eq!(list.len(), 6);
        // The header bar must actually cover the top of the canvas.
        let header = &list.ops()[1];
        match header {
            PaintOp::FillRect { rect, color } => {
                assert_eq!(color, &Color::new(31, 111, 235, 255));
                assert_eq!((rect.x, rect.y, rect.width), (0, 0, 640));
            }
            other => panic!("expected a FillRect header, got {other:?}"),
        }
        // The three text glyphs: "ABC" at 64 px em, pen x 200, baseline 220.
        // Fixture metrics (units_per_em 1000; ink bbox (50,0)-(450,700)
        // y-up) give k = 0.064: ink x [3.2, 28.8], y [-44.8, 0] per glyph
        // => left = floor(3.2) = 3, top = floor(-44.8) = -45,
        // width = ceil(28.8) - 3 = 26, height = 0 - (-45) = 45.
        // Advances 500/600/700 font units => 32.0/38.4/44.8 px; pens
        // 200.0/232.0/270.4 => dest x = floor(203)/floor(235)/floor(273.4)
        // = 203/235/273; dest y = 220 + (-45) = 175.
        let expected = [(203, 175), (235, 175), (273, 175)];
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
        // Interior of the 'A' bitmap (row 1, col 1): full coverage => exact
        // ink over white.
        assert_eq!(fb.pixel(204, 176), Some(Color::new(90, 90, 90, 255)));
        // Corner (row 0, col 0): coverage 0.8 x 0.8 = 0.64 => round(163.2)
        // = 163; ink (90,90,90) alpha 163 over white => (149,149,149,255)
        // by the D23 truncating math.
        assert_eq!(fb.pixel(203, 175), Some(Color::new(149, 149, 149, 255)));
        // Right of the last glyph's ink (C covers 273..298) and the far
        // content area: untouched white.
        assert_eq!(fb.pixel(300, 176), Some(Color::WHITE));
        assert_eq!(fb.pixel(500, 300), Some(Color::WHITE));
    }

    #[test]
    fn should_be_deterministic_for_identical_dimensions() {
        assert_eq!(sample_page(640, 360).ops(), sample_page(640, 360).ops());
    }
}
