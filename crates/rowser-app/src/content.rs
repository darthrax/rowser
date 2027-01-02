//! The content pipeline as a pure function: an HTML string becomes a
//! rasterized framebuffer (leg 17, docs/decisions.md D36). Extracted from
//! the headless render entry point so `--render` and the windowed mode
//! share one deterministic path: parse ([rowser_dom]) -> stylesheet
//! ([rowser_css]) -> layout ([rowser_layout]) at `width` -> display-list glue
//! ([crate::page]) -> CPU rasterizer (D23/D35). File IO, PNG encoding, and
//! font selection stay with the callers.
//!
//! The font seam is injected as a [`TextContext`] so the pipeline stays
//! testable on error paths; production callers pass the committed fixture
//! font ([`crate::sample::SAMPLE_FONT`], D28's hermetic policy) so both the
//! byte-compared gate reference (D24/D30) and windowed presentation remain
//! machine-independent.

use std::collections::BTreeMap;
use std::fmt;

use rowser_css::{Stylesheet, stylesheet_from_document};
use rowser_dom::{Document, parse};
use rowser_layout::{LayoutError, LayoutResult, TextContext, layout, layout_tree, set_run_text};
use rowser_render::{DisplayList, Framebuffer};
use rowser_script::MediaDisplayState;

use crate::hit::RunPath;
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
    /// An edited control's run path no longer names a run in the rebuilt
    /// tree (leg 24): the kept document and the edit state disagree — an
    /// internal inconsistency (D35 precedent: signal it, never silently
    /// drop the edit).
    StaleOverride(RunPath),
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout(err) => write!(f, "{err}"),
            Self::Paint(err) => write!(f, "{err}"),
            Self::StaleOverride(path) => write!(
                f,
                "the edited control at path {path:?} no longer exists in the page"
            ),
        }
    }
}

impl std::error::Error for ContentError {}

/// A built page: the parsed document and its stylesheet (kept for the
/// form-edit re-layout, leg 24), the laid-out tree, its display list, and
/// its total height — the pieces the scroll (D37), focus (leg 21), and
/// form-edit (leg 24) seams need. The list is built once (glyph
/// rasterization included); scrolling only translates and re-rasterizes
/// it, a focus change rebuilds it from the kept tree, and a form edit
/// re-layouts through [`Page::relayout`].
pub(crate) struct Page {
    /// The parsed document (the re-layout source, leg 24).
    document: Document,
    /// The document's stylesheet (the re-layout source, leg 24).
    sheet: Stylesheet,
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

    /// The parsed document — the script surface's hydration source (D60):
    /// the windowed entry hydrates the presented page's document into the
    /// realm engine the click→dispatch wiring drives.
    pub(crate) fn document(&self) -> &Document {
        &self.document
    }

    /// The laid-out tree (D39 hit fragments live on its runs).
    pub(crate) fn result(&self) -> &LayoutResult {
        &self.result
    }

    /// Rebuilds the display list with `focus` applied (the focus-change
    /// seam, leg 21), the toggled controls' checked state (leg 25), and
    /// the focused control's caret character index (leg 33): the list is
    /// rebuilt from the kept tree. On failure the previous list stays
    /// (atomic), so a broken focus, caret, or toggle never leaves a
    /// half-built page. `captions` carries the active caption texts per
    /// media element id (the D189 display seat).
    pub(crate) fn rebuild(
        &mut self,
        focus: Option<&[usize]>,
        checked: &BTreeMap<RunPath, bool>,
        caret: Option<usize>,
        text: &TextContext<'_>,
        media_states: &[MediaDisplayState],
        captions: &[(usize, String)],
    ) -> Result<(), ContentError> {
        let list = display_list(
            &self.result,
            text,
            focus,
            checked,
            caret,
            media_states,
            captions,
        )
        .map_err(ContentError::Paint)?;
        self.list = list;
        Ok(())
    }

    /// Re-lays-out the page from a realm snapshot's document (leg 75,
    /// D83): the box tree rebuilds from the snapshot (the realm is the
    /// live DOM now), the stylesheet stays parse-time (the realm surface
    /// has no head-content access — D59; script-added `<style>` elements
    /// are a recorded refinement), and the display list rebuilds with no
    /// focus, toggles, or caret (the interaction state resets — the
    /// mutation invalidates every run path, the navigation posture D68).
    /// Atomic: on failure the previous document/result/list/height stay
    /// (D35 precedent).
    pub(crate) fn replace_document(
        &mut self,
        document: Document,
        width: u32,
        text: &TextContext<'_>,
    ) -> Result<(), ContentError> {
        let result =
            layout(&document, &self.sheet, width as f32, text).map_err(ContentError::Layout)?;
        // The structural rebuild rides the default media state (the D177
        // recorded refinement): the live realm state rides the repaint
        // seam ([`Page::rebuild`]); the playback cadence (the next leg)
        // keeps the live state fresh while playing.
        let list = display_list(&result, text, None, &BTreeMap::new(), None, &[], &[])
            .map_err(ContentError::Paint)?;
        self.content_height = result.height_px;
        self.result = result;
        self.list = list;
        self.document = document;
        Ok(())
    }

    /// Re-layouts the page with edited control values applied (the
    /// form-edit seam, leg 24), the toggled controls' checked state
    /// (leg 25), and the focused control's caret character index (leg
    /// 33): rebuilds the box tree from the kept document, rewrites each
    /// edited control's run text ([`set_run_text`]), re-runs layout at
    /// `width` px, and rebuilds the display list with `focus`, `checked`,
    /// and `caret`. The tree structure is identical to the built page
    /// (same document, same sheet), so the run paths stay valid; an
    /// override naming a missing run is an internal inconsistency
    /// ([`ContentError::StaleOverride`]). Atomic: on failure the previous
    /// result/list/height stay (D35 precedent).
    pub(crate) fn relayout(
        &mut self,
        overrides: &BTreeMap<RunPath, String>,
        checked: &BTreeMap<RunPath, bool>,
        caret: Option<usize>,
        width: u32,
        focus: Option<&[usize]>,
        text: &TextContext<'_>,
    ) -> Result<(), ContentError> {
        let mut tree = rowser_layout::build(&self.document, &self.sheet);
        for (path, value) in overrides {
            if !set_run_text(&mut tree, path, value) {
                return Err(ContentError::StaleOverride(path.clone()));
            }
        }
        let result = layout_tree(&tree, width as f32, text).map_err(ContentError::Layout)?;
        // The structural rebuild rides the default media state (the D177
        // recorded refinement — the live state rides [`Page::rebuild`]).
        let list = display_list(&result, text, focus, checked, caret, &[], &[])
            .map_err(ContentError::Paint)?;
        self.content_height = result.height_px;
        self.result = result;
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
    let list = display_list(&result, text, None, &BTreeMap::new(), None, &[], &[])
        .map_err(ContentError::Paint)?;
    let content_height = result.height_px;
    Ok(Page {
        document,
        sheet,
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

/// The windowed presentation raster (leg 148, D156; the theme consumer
/// rides leg 153, D161): the page content shifts below the chrome band
/// and the band rows paint over the window's top in `theme`'s band color.
/// The display list translates by `scroll_y - band` (the scroll moves
/// content up; the band moves it back down below the chrome), the raster
/// fills the whole `surface` (the band rows + the page region), and the
/// band paints last — the page content scrolled above the viewport is
/// hidden under the band (the browser shape: the viewport starts below the
/// chrome). A zero band is the pre-chrome geometry exactly (the test
/// helpers and the headless-windowed state ride it); a surface at or below
/// the band height clips every page op out and the band covers all (the
/// windowed path keeps the last frame on that degenerate shape — the D48
/// posture extends — but the composite shape stays defined).
///
/// The headless paths ([`raster`] via [`render`], the screenshot and
/// real-content entries) never ride the band — the byte-compared gate
/// references stay identical.
pub(crate) fn raster_band(
    page: &Page,
    scroll_y: f32,
    surface_width: u32,
    surface_height: u32,
    band: u32,
    theme: crate::chrome::Theme,
) -> Framebuffer {
    // The paint model is integer px (D23): floor the float offset so
    // fractional scroll positions snap deterministically; the band shifts
    // the content down below the chrome (the D156 geometry).
    let dy = scroll_y.floor() as i32 - band as i32;
    let list = crate::page::translated(&page.list, dy);
    let mut fb = Framebuffer::new(surface_width, surface_height);
    list.rasterize(&mut fb);
    crate::chrome::paint_band(&mut fb, surface_width, band, theme);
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
    use crate::hit::run_at;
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

    // --- The windowed band composite (leg 148, D156) -------------------------
    //
    // `raster_band` is the windowed presentation path: the page content
    // shifts below the chrome band and the band rows paint over the top.
    // The headless paths keep riding `raster` (the byte-compared references
    // never see a band).

    /// The fragment fixture: div margin 20 + #eef background, 100x40 — the
    /// background box (20, 20, 100, 40) at the document origin (the body
    /// carries no UA margin in v0).
    const BAND_FRAGMENT: &str = "<style>div { margin: 20px; background: #eef; width: 100px; height: 40px }</style>\
         <div></div>";

    #[test]
    fn should_raster_band_zero_identical_to_the_plain_raster() {
        // The band-0 geometry is the pre-chrome shape exactly — the test
        // helpers and the headless-windowed state ride it.
        let page = build(BAND_FRAGMENT, 640, &fixture_text()).expect("the pipeline must not fail");
        let plain = raster(&page, 0.0, 640, 360);
        let banded = raster_band(&page, 0.0, 640, 360, 0, crate::chrome::Theme::Light);
        assert_eq!(banded.width(), 640);
        assert_eq!(banded.height(), 360);
        assert_eq!(
            banded.as_raw(),
            plain.as_raw(),
            "the band-0 raster is identical"
        );
    }

    #[test]
    fn should_shift_the_page_content_below_the_band() {
        let page = build(BAND_FRAGMENT, 640, &fixture_text()).expect("the pipeline must not fail");
        let fb = raster_band(&page, 0.0, 640, 360, 28, crate::chrome::Theme::Light);
        let band = crate::chrome::band_color(crate::chrome::Theme::Light);
        // The band rows paint over the window's top.
        assert_eq!(fb.pixel(300, 5), Some(band), "the band's top rows");
        assert_eq!(fb.pixel(300, 27), Some(band), "the band's last row");
        // The fragment (20, 20, 100, 40) shifts +28: the background box
        // lands at (20, 48) — its content rows ride below the band.
        assert_eq!(
            fb.pixel(50, 53),
            Some(Color::new(238, 238, 255, 255)),
            "the fragment's background rides below the band"
        );
        // The row where the fragment's top would have been (y 25) is band.
        assert_eq!(
            fb.pixel(50, 25),
            Some(band),
            "the fragment's top rows hide under the band"
        );
        // The page background below the fragment rides white.
        assert_eq!(fb.pixel(300, 328), Some(Color::WHITE));
    }

    #[test]
    fn should_raster_the_band_in_the_dark_theme_color() {
        // The D161 theme consumer: the dark theme paints the band rows
        // with the dark toolbar gray; the page content rides unchanged
        // (the theme themes the chrome, not the document).
        let page = build(BAND_FRAGMENT, 640, &fixture_text()).expect("the pipeline must not fail");
        let fb = raster_band(&page, 0.0, 640, 360, 28, crate::chrome::Theme::Dark);
        let band = crate::chrome::band_color(crate::chrome::Theme::Dark);
        assert_eq!(fb.pixel(300, 5), Some(band), "the dark band's top rows");
        assert_eq!(fb.pixel(300, 27), Some(band), "the dark band's last row");
        // The page background below the fragment rides white (the
        // document is untouched by the theme).
        assert_eq!(fb.pixel(300, 328), Some(Color::WHITE));
    }

    #[test]
    fn should_shift_the_scrolled_content_below_the_band() {
        let page = build(BAND_FRAGMENT, 640, &fixture_text()).expect("the pipeline must not fail");
        // Scroll 50: document row d lands at window row d - 50 + 28 = d - 22.
        // The fragment's background rows [20, 60) land at window rows
        // [-2, 38): the visible slice below the band is [28, 38) — window
        // row 30 reads document row 52, inside the fragment.
        let fb = raster_band(&page, 50.0, 640, 360, 28, crate::chrome::Theme::Light);
        let band = crate::chrome::band_color(crate::chrome::Theme::Light);
        assert_eq!(fb.pixel(50, 10), Some(band), "the band rows ride first");
        assert_eq!(
            fb.pixel(50, 30),
            Some(Color::new(238, 238, 255, 255)),
            "the scrolled fragment shows through below the band"
        );
        assert_eq!(
            fb.pixel(50, 39),
            Some(Color::WHITE),
            "the fragment's bottom rows end at window row 38"
        );
    }

    #[test]
    fn should_paint_the_whole_surface_when_the_band_eats_it() {
        // The degenerate surface (the window height at or below the band):
        // the page ops shift out of the buffer and the band covers all —
        // the windowed path keeps the last frame instead (the D48 posture
        // extends), but the composite shape stays defined.
        let page = build(BAND_FRAGMENT, 640, &fixture_text()).expect("the pipeline must not fail");
        let fb = raster_band(&page, 0.0, 640, 20, 28, crate::chrome::Theme::Light);
        let band = crate::chrome::band_color(crate::chrome::Theme::Light);
        assert_eq!(fb.pixel(0, 0), Some(band));
        assert_eq!(fb.pixel(320, 19), Some(band));
        assert_eq!(
            fb.pixel(50, 10),
            Some(band),
            "the fragment is clipped out of the degenerate surface"
        );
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
        page.rebuild(
            Some(&RING_PATH),
            &BTreeMap::new(),
            None,
            &fixture_text(),
            &[],
            &[],
        )
        .expect("the rebuild must not fail");
        assert_ne!(
            page.list.ops(),
            unfocused.as_slice(),
            "the focus ring changes the list"
        );
        // Rebuilding without focus restores the original list exactly.
        page.rebuild(None, &BTreeMap::new(), None, &fixture_text(), &[], &[])
            .expect("the rebuild must not fail");
        assert_eq!(page.list.ops(), unfocused.as_slice());
    }

    // --- The form-edit re-layout seam (leg 24) --------------------------------

    /// The input fixture: a text input showing "AB" (the root's inline
    /// group is the body box's child 0; the run is [0, 0, 0]).
    const INPUT_HTML: &str = "<body><input type=\"text\" value=\"AB\"></body>";
    /// The input run's path in [`INPUT_HTML`].
    const INPUT_PATH: [usize; 3] = [0, 0, 0];

    /// The run at `path` in `page` (panics without a run).
    fn page_run<'p>(page: &'p Page, path: &[usize]) -> &'p rowser_layout::LaidRun {
        run_at(&page.result, path).expect("the path names a run")
    }
    /// Counts the display list's glyph blits.
    fn glyph_blits(page: &Page) -> usize {
        page.list
            .ops()
            .iter()
            .filter(|op| matches!(op, rowser_render::PaintOp::DrawGlyph { .. }))
            .count()
    }

    #[test]
    fn should_relayout_with_the_edited_control_value() {
        let mut page = build(INPUT_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(page_run(&page, &INPUT_PATH).text, "AB");
        assert_eq!(glyph_blits(&page), 2, "A and B blit (the font maps them)");
        let mut overrides = BTreeMap::new();
        overrides.insert(INPUT_PATH.to_vec(), "ABC".to_owned());
        page.relayout(
            &overrides,
            &BTreeMap::new(),
            None,
            640,
            None,
            &fixture_text(),
        )
        .expect("the relayout must not fail");
        // The edited value shapes with fresh geometry: three blits, the
        // fragment spans the new ink (28.8 px at 16 px em).
        let run = page_run(&page, &INPUT_PATH);
        assert_eq!(run.text, "ABC");
        assert_eq!(glyph_blits(&page), 3);
        assert_eq!(
            run.fragments,
            vec![rowser_layout::RectF {
                x: 0.0,
                y: 0.0,
                width: 28.8,
                height: 16.0,
            }]
        ); // The default path (no overrides) stays identical: relayout with an
        // empty map reproduces the built page's list exactly.
        let mut plain =
            build(INPUT_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        let built: Vec<_> = plain.list.ops().to_vec();
        plain
            .relayout(
                &BTreeMap::new(),
                &BTreeMap::new(),
                None,
                640,
                None,
                &fixture_text(),
            )
            .expect("the relayout must not fail");
        assert_eq!(
            plain.list.ops(),
            built.as_slice(),
            "an empty override map is a no-op"
        );
        assert_eq!(plain.content_height(), page.content_height());
    }

    #[test]
    fn should_update_the_content_height_when_an_edit_wraps() {
        // 40 "ABC" words (33.6 px apart: 28.8 ink + 4.8 space) exceed the
        // 640 px viewport: the edited value wraps to three lines and the
        // page grows (the scroll seam's height source follows the edit).
        let long: String = std::iter::repeat_n("ABC ", 40)
            .collect::<String>()
            .trim_end()
            .to_owned();
        let mut page = build(INPUT_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        assert_eq!(page.content_height(), 16.0, "one line before the edit");
        let mut overrides = BTreeMap::new();
        overrides.insert(INPUT_PATH.to_vec(), long);
        page.relayout(
            &overrides,
            &BTreeMap::new(),
            None,
            640,
            None,
            &fixture_text(),
        )
        .expect("the relayout must not fail");
        assert_eq!(page.content_height(), 48.0, "three lines of 16 px");
        assert_eq!(
            page_run(&page, &INPUT_PATH).fragments.len(),
            3,
            "one fragment per line (D39)"
        );
    }

    #[test]
    fn should_report_a_stale_override_and_keep_the_page() {
        let mut page = build(INPUT_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        let before = page.list.ops().to_vec();
        let mut overrides = BTreeMap::new();
        overrides.insert(vec![0, 9, 0], "X".to_owned());
        let err = page
            .relayout(
                &overrides,
                &BTreeMap::new(),
                None,
                640,
                None,
                &fixture_text(),
            )
            .expect_err("a missing run must fail the relayout");
        assert!(
            matches!(err, ContentError::StaleOverride(ref path) if *path == vec![0, 9, 0]),
            "got {err:?}"
        );
        // Atomic: the failed relayout changed nothing.
        assert_eq!(page.list.ops(), before.as_slice());
        assert_eq!(page_run(&page, &INPUT_PATH).text, "AB");
        assert_eq!(page.content_height(), 16.0);
    }

    // --- The toggle seam (leg 25) ----------------------------------------------

    /// The checkbox fixture: a checked checkbox at the body origin (the
    /// run is [0, 0, 0]); its value "on" is suppressed placeholder ink, so
    /// the list's only fills are the control box's.
    const CHECKBOX_HTML: &str = "<body><input type=\"checkbox\" checked></body>";
    /// The checkbox run's path in [`CHECKBOX_HTML`].
    const CHECKBOX_PATH: [usize; 3] = [0, 0, 0];

    /// Counts the display list's fill-rect ops (the control box's strips).
    fn fill_rects(page: &Page) -> usize {
        page.list
            .ops()
            .iter()
            .filter(|op| matches!(op, rowser_render::PaintOp::FillRect { .. }))
            .count()
    }

    #[test]
    fn should_rebuild_the_list_with_a_toggled_control() {
        let mut page =
            build(CHECKBOX_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        // The checked seed paints the mark: 4 border strips + 1 mark.
        assert_eq!(fill_rects(&page), 5, "the checked box paints a mark");
        let seed: Vec<_> = page.list.ops().to_vec();
        // Toggling it off drops the mark.
        let mut toggles = BTreeMap::new();
        toggles.insert(CHECKBOX_PATH.to_vec(), false);
        page.rebuild(None, &toggles, None, &fixture_text(), &[], &[])
            .expect("the rebuild must not fail");
        assert_eq!(fill_rects(&page), 4, "the unchecked box has no mark");
        assert_ne!(page.list.ops(), seed.as_slice());
        // Without the toggle the seed rules again — the list restores.
        page.rebuild(None, &BTreeMap::new(), None, &fixture_text(), &[], &[])
            .expect("the rebuild must not fail");
        assert_eq!(page.list.ops(), seed.as_slice());
    }

    #[test]
    fn should_apply_value_and_toggle_overrides_together() {
        // A text input (the edit) and a checked checkbox (the toggle) on
        // one page: relayout applies both override maps at once.
        let html = "<body><input type=\"text\" value=\"AB\">\
                    <input type=\"checkbox\" checked></body>";
        let mut page = build(html, 640, &fixture_text()).expect("the pipeline must not fail");
        // Runs: the text input [0, 0, 0] ("AB" blits), the checkbox
        // [0, 0, 1] (seed checked: mark + border).
        assert_eq!(fill_rects(&page), 5, "the checked seed paints a mark");
        let mut values = BTreeMap::new();
        values.insert(vec![0, 0, 0], "ABC".to_owned());
        let mut toggles = BTreeMap::new();
        toggles.insert(vec![0, 0, 1], false);
        page.relayout(&values, &toggles, None, 640, None, &fixture_text())
            .expect("the relayout must not fail");
        assert_eq!(page_run(&page, &[0, 0, 0]).text, "ABC", "the edit applied");
        assert_eq!(glyph_blits(&page), 3, "the edited value shapes");
        assert_eq!(fill_rects(&page), 4, "the toggle applied");
    }

    #[test]
    fn should_relayout_an_edited_empty_control_value() {
        // D45: the empty control's box fragment gives way to the edited
        // value's text geometry on re-layout (v0: the box paints only
        // while the value is empty).
        let html = "<body><input type=\"text\"></body>";
        let mut page = build(html, 640, &fixture_text()).expect("the pipeline must not fail");
        let run = page_run(&page, &[0, 0, 0]);
        assert_eq!(run.text, "");
        assert_eq!(
            run.fragments,
            vec![rowser_layout::RectF {
                x: 0.0,
                y: 0.0,
                width: 160.0,
                height: 16.0,
            }],
            "the built page carries the box fragment"
        );
        let mut overrides = BTreeMap::new();
        overrides.insert(vec![0, 0, 0], "AB".to_owned());
        page.relayout(
            &overrides,
            &BTreeMap::new(),
            None,
            640,
            None,
            &fixture_text(),
        )
        .expect("the relayout must not fail");
        let run = page_run(&page, &[0, 0, 0]);
        assert_eq!(run.text, "AB");
        assert_eq!(glyph_blits(&page), 2, "the edited value shapes");
        assert_eq!(
            run.fragments,
            vec![rowser_layout::RectF {
                x: 0.0,
                y: 0.0,
                width: 17.6,
                height: 16.0,
            }],
            "the value's ink geometry replaces the box"
        );
    }

    // --- The caret seam (leg 33) ----------------------------------------------

    #[test]
    fn should_rebuild_the_list_with_the_caret_glyph() {
        let mut page = build(INPUT_HTML, 640, &fixture_text()).expect("the pipeline must not fail");
        let no_caret: Vec<_> = page.list.ops().to_vec();
        // Focus + a caret index paints the caret bar into the list.
        page.rebuild(
            Some(&INPUT_PATH),
            &BTreeMap::new(),
            Some(1),
            &fixture_text(),
            &[],
            &[],
        )
        .expect("the rebuild must not fail");
        assert_ne!(
            page.list.ops(),
            no_caret.as_slice(),
            "the caret changes the list"
        );
        // Without the caret the focus ring only; without focus the built
        // list restores exactly (the default path is unchanged).
        page.rebuild(
            Some(&INPUT_PATH),
            &BTreeMap::new(),
            None,
            &fixture_text(),
            &[],
            &[],
        )
        .expect("the rebuild must not fail");
        page.rebuild(None, &BTreeMap::new(), None, &fixture_text(), &[], &[])
            .expect("the rebuild must not fail");
        assert_eq!(page.list.ops(), no_caret.as_slice());
    }
}
