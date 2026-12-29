//! The content pipeline as a pure function: an HTML string becomes a
//! rasterized framebuffer (leg 17, docs/decisions.md D36). Extracted from
//! the headless render entry point so `--render` and the windowed mode
//! share one deterministic path: parse ([rowse_dom]) -> stylesheet
//! ([rowse_css]) -> layout ([rowse_layout]) at `width` -> display-list glue
//! ([crate::page]) -> CPU rasterizer (D23/D35). File IO, PNG encoding, and
//! font selection stay with the callers.
//!
//! The font seam is injected as a [`TextContext`] so the pipeline stays
//! testable on error paths; production callers pass the committed fixture
//! font ([`crate::sample::SAMPLE_FONT`], D28's hermetic policy) so both the
//! byte-compared gate reference (D24/D30) and windowed presentation remain
//! machine-independent.

use std::fmt;

use rowser_css::stylesheet_from_document;
use rowser_dom::parse;
use rowser_layout::{LayoutError, LayoutResult, TextContext, layout};
use rowser_render::{DisplayList, Framebuffer};

use crate::page::{PaintError, display_list};

/// Why the content pipeline failed. Only the font seam (layout) and the
/// glyph raster seam (paint) can fail; for valid committed input both
/// signal an internal inconsistency rather than bad input (D35).
#[derive(Debug)]
pub(crate) enum ContentError {
    /// The layout stage rejected the font seam.
    Layout(LayoutError),
    /// The display-list glue's raster seam failed (see [`PaintError`]).
    Paint(PaintError),
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout(err) => write!(f, "{err}"),
            Self::Paint(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ContentError {}

/// A built page: the laid-out tree, its display list, and its total
/// height — the pieces the scroll (D37) and focus (leg 21) seams need. The
/// list is built once (glyph rasterization included); scrolling only
/// translates and re-rasterizes it, and a focus change rebuilds it from
/// the kept tree.
pub(crate) struct Page {
    /// The laid-out tree: hit-testing consumes its D39 run fragments.
    result: LayoutResult,
    /// The display list of the whole document, at the top of the content,
    /// built with the current focus.
    list: DisplayList,
    /// Total document height in px (the root margin-box bottom).
    content_height: f32,
}

impl Page {
    /// The total document height in px.
    pub(crate) fn content_height(&self) -> f32 {
        self.content_height
    }

    /// The laid-out tree (D39 hit fragments live on its runs).
    pub(crate) fn result(&self) -> &LayoutResult {
        &self.result
    }

    /// Rebuilds the display list with `focus` applied (the focus-change
    /// seam, leg 21): the list is rebuilt from the kept tree. On failure
    /// the previous list stays (atomic), so a broken focus never leaves a
    /// half-built page.
    pub(crate) fn rebuild(
        &mut self,
        focus: Option<&[usize]>,
        text: &TextContext<'_>,
    ) -> Result<(), ContentError> {
        let list = display_list(&self.result, text, focus).map_err(ContentError::Paint)?;
        self.list = list;
        Ok(())
    }
}

/// Runs the parse -> stylesheet -> layout -> display-list half of the
/// content pipeline over `html` at `width` px, returning the built page.
pub(crate) fn build(html: &str, width: u32, text: &TextContext<'_>) -> Result<Page, ContentError> {
    let document = parse(html);
    let sheet = stylesheet_from_document(&document);
    let result = layout(&document, &sheet, width as f32, text).map_err(ContentError::Layout)?;
    let list = display_list(&result, text, None).map_err(ContentError::Paint)?;
    let content_height = result.height_px;
    Ok(Page {
        result,
        list,
        content_height,
    })
}

/// Rasterizes `page` into a `width` x `height` framebuffer with the viewport
/// scrolled to `scroll_y` px down the document: every op shifts up by the
/// floored offset (the rasterizer clips what leaves the canvas).
pub(crate) fn raster(page: &Page, scroll_y: f32, width: u32, height: u32) -> Framebuffer {
    // The paint model is integer px (D23): floor the float offset so
    // fractional scroll positions snap deterministically.
    let dy = scroll_y.floor() as i32;
    let list = crate::page::translated(&page.list, dy);
    let mut fb = Framebuffer::new(width, height);
    list.rasterize(&mut fb);
    fb
}

/// Runs the full content pipeline over `html` and rasterizes the result
/// into a `width` x `height` framebuffer at the top of the document (the
/// scroll seam lives in [`build`] + [`raster`], leg 18, D37).
///
/// # Errors
///
/// Returns [`ContentError::Layout`] if the layout stage fails (e.g. invalid
/// font data at the font seam) and [`ContentError::Paint`] if glyph
/// rasterization fails.
pub(crate) fn render(
    html: &str,
    width: u32,
    height: u32,
    text: &TextContext<'_>,
) -> Result<Framebuffer, ContentError> {
    let page = build(html, width, text)?;
    Ok(raster(&page, 0.0, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::SAMPLE_FONT;
    use rowser_render::Color;

    /// The production font seam: the committed deterministic fixture font
    /// (D28 test-font policy, compile-time embed — no runtime IO).
    fn fixture_text() -> TextContext<'static> {
        TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        }
    }

    #[test]
    fn should_rasterize_styled_content_at_the_requested_size() {
        // div: margin 20, 2 px solid #333 border, #eef background, 100x40
        // content -> border box (20, 20, 104, 44). The top border strip
        // covers y 20..22; the content area (22, 22) onward is #eef. No
        // text, so no glyph ops and no font dependence beyond layout.
        let html = "<style>div { margin: 20px; border: 2px solid #333; \
                    background: #eef; width: 100px; height: 40px }</style>\
                    <div></div>";
        let fb = render(html, 640, 360, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(fb.pixel(100, 50), Some(Color::new(238, 238, 255, 255)));
        assert_eq!(fb.pixel(21, 21), Some(Color::new(51, 51, 51, 255)));
        assert_eq!(fb.pixel(300, 300), Some(Color::WHITE));
    }

    #[test]
    fn should_honor_a_custom_canvas_size() {
        // A full-viewport div fills whatever canvas it is rasterized into.
        let html =
            "<style>div { background: #00f; width: 100px; height: 100px }</style><div></div>";
        let fb = render(html, 32, 16, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(fb.pixel(0, 0), Some(Color::new(0, 0, 255, 255)));
        // Outside the framebuffer's bounds: no pixel, not an out-of-range panic.
        assert_eq!(fb.pixel(32, 16), None);
    }

    #[test]
    fn should_report_layout_errors_from_the_font_seam() {
        // Invalid font data must surface as a ContentError::Layout, not a
        // panic: the windowed and headless callers map it to their own
        // error taxonomies (D36 fail-fast).
        let bad = TextContext {
            font_data: b"definitely not a font",
            face_index: 0,
        };
        let err = render("<div>hi</div>", 640, 360, &bad)
            .expect_err("an invalid font seam must fail layout");
        assert!(matches!(err, ContentError::Layout(_)), "got {err:?}");
    }

    #[test]
    fn should_be_deterministic_for_identical_input() {
        let html = "<style>div { background: #eef; width: 40px; height: 40px }</style><div></div>";
        let first = render(html, 128, 64, &fixture_text()).expect("the pipeline must not fail");
        let second = render(html, 128, 64, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(first.pixel(10, 10), second.pixel(10, 10));
        assert_eq!(first.pixel(127, 63), second.pixel(127, 63));
    }

    /// Five 100 px color bands (red, green, blue, yellow, magenta): 500 px
    /// of content in a 640x360 canvas, so the scroll seam has real range.
    /// Class selectors, not inline styles (inline `style` attributes are a
    /// recorded CSS refinement).
    const BANDS: &str = "<style>body { margin: 0 } \
        div { width: 640px; height: 100px } \
        .r { background: #f00 } .g { background: #0f0 } .b { background: #00f } \
        .y { background: #ff0 } .m { background: #f0f }</style> \
        <div class=\"r\"></div><div class=\"g\"></div><div class=\"b\"></div> \
        <div class=\"y\"></div><div class=\"m\"></div>";

    #[test]
    fn should_scroll_content_by_the_offset() {
        let page = build(BANDS, 640, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(page.content_height(), 500.0, "five 100 px bands");
        // At the top: the first band fills the visible area.
        let top = raster(&page, 0.0, 640, 360);
        assert_eq!(top.pixel(10, 50), Some(Color::new(255, 0, 0, 255)));
        // 150 px down: screen y 25 shows document y 175 — the green band.
        let mid = raster(&page, 150.0, 640, 360);
        assert_eq!(mid.pixel(10, 25), Some(Color::new(0, 255, 0, 255)));
        // 200 px down: screen y 0 shows document y 200 — the blue band.
        let bottom = raster(&page, 200.0, 640, 360);
        assert_eq!(bottom.pixel(10, 0), Some(Color::new(0, 0, 255, 255)));
    }

    #[test]
    fn should_floor_the_scroll_offset() {
        // The paint model is integer px (D23): 10.5 floors to the same view
        // as 10.
        let page = build(BANDS, 640, &fixture_text()).expect("the pipeline must not fail");
        let a = raster(&page, 10.5, 640, 360);
        let b = raster(&page, 10.0, 640, 360);
        for y in (0..360).step_by(37) {
            assert_eq!(a.pixel(10, y), b.pixel(10, y));
        }
    }

    #[test]
    fn should_render_identically_at_a_zero_offset() {
        // The scroll seam must not change the unscrolled path: render() and
        // raster(build(), 0) agree pixel for pixel.
        let html = "<style>div { background: #eef; width: 40px; height: 40px; margin: 10px }</style>\
                    <div>x</div>";
        let via_render =
            render(html, 128, 64, &fixture_text()).expect("the pipeline must not fail");
        let page = build(html, 128, &fixture_text()).expect("the pipeline must not fail");
        let via_raster = raster(&page, 0.0, 128, 64);
        for y in 0..64 {
            for x in 0..128 {
                assert_eq!(via_render.pixel(x, y), via_raster.pixel(x, y));
            }
        }
    }

    // --- The focus-change seam (leg 21) --------------------------------------

    /// The ring fixture: div margin 20 wrapping an anchor "AB" (the same
    /// shape the page.rs ring tests pin).
    const RING_HTML: &str =
        "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";
    /// The anchor run's path in [`RING_HTML`]: div (child 0) > inline
    /// (child 0) > segment 0 > run 0.
    const RING_PATH: [usize; 4] = [0, 0, 0, 0];

    #[test]
    fn should_keep_the_laid_out_tree_for_hit_testing() {
        let page = build(RING_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        let result = page.result();
        assert!(
            result.height_px > 0.0,
            "the tree carries the document height"
        );
        // D39 fragments are reachable through the kept tree.
        let rowser_layout::LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let rowser_layout::LaidChild::Inline(inline) = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(
            inline.segments[0].runs[0].fragments.len(),
            1,
            "the anchor run carries its hit fragment"
        );
    }

    #[test]
    fn should_rebuild_the_list_when_focus_changes() {
        let mut page = build(RING_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        let unfocused: Vec<_> = page.list.ops().to_vec();
        page.rebuild(Some(&RING_PATH), &fixture_text())
            .expect("the rebuild must not fail");
        assert_ne!(
            page.list.ops(),
            unfocused.as_slice(),
            "the focus ring changes the list"
        );
        // Rebuilding without focus restores the original list exactly.
        page.rebuild(None, &fixture_text())
            .expect("the rebuild must not fail");
        assert_eq!(page.list.ops(), unfocused.as_slice());
    }
}
