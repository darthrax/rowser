//! Placeholder "styled page" display list for the headless screenshot gate
//! (docs/decisions.md D24). Until Phase 2 produces real content, this fixed
//! list exercises the paint pipeline (clear + layered fills) deterministically
//! at any canvas size; the verify.sh reference check compares its rendered
//! PNG against a committed fixture.

use rowser_render::{Color, DisplayList, PaintOp, Rect};

/// Fixed canvas width of the placeholder page (headless screenshot gate,
/// docs/decisions.md D24, and the windowed mode, D26).
pub(crate) const SAMPLE_WIDTH: u32 = 640;
/// Fixed canvas height of the placeholder page (D24, D26).
pub(crate) const SAMPLE_HEIGHT: u32 = 360;

/// Builds the placeholder page at `width` x `height`.
///
/// Layout: white background, a blue header bar across the top, a light-gray
/// sidebar on the left, and three dark-gray "text lines" in the content area.
/// Parts that would collapse to zero size on tiny canvases are skipped, so
/// every emitted rect is non-empty and inside the canvas.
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

    // Three "text lines" spaced through the body, right of the sidebar.
    let line_h = (height / 30).max(1);
    let content_x = sidebar_w + (width - sidebar_w) / 8;
    let line_w = width / 2;
    for i in 0..3u32 {
        let y = body_y + body_h * (2 * i + 1) / 8;
        push_fill(
            &mut list,
            Rect::new(content_x as i32, y as i32, line_w, line_h),
            Color::new(90, 90, 90, 255),
        );
    }
    list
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
    use rowser_render::PaintOp;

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
    fn should_paint_background_header_sidebar_and_text_lines() {
        // 640x360: clear + header + sidebar + three text lines.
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
    }

    #[test]
    fn should_be_deterministic_for_identical_dimensions() {
        assert_eq!(sample_page(640, 360).ops(), sample_page(640, 360).ops());
    }
}
