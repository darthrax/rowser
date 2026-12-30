//! Headless real-content render: an HTML file becomes pixels through the
//! full engine pipeline — parse ([rowser_dom]) -> stylesheet
//! ([rowser_css]) -> layout ([rowser_layout]) -> display-list glue
//! ([crate::page]) -> CPU rasterizer -> PNG (leg 16, docs/decisions.md
//! D35; the pipeline itself is shared with the windowed mode via
//! [crate::content], leg 17/D36). No window, event loop, or display is
//! involved, so the mode runs anywhere.
//!
//! The font is the committed fixture font via [`crate::sample::SAMPLE_FONT`]
//! (D28's hermetic policy): shaping and rasterization of fixed bytes are
//! deterministic, so the rendered PNG is machine-independent and can be
//! byte-compared against a committed reference — the same policy as the
//! placeholder screenshot gate (D24/D30). Real-face matching through
//! [`rowser_text::FontSystem`] is a recorded refinement; the viewport is the
//! D24 gate canvas (640x360).

use std::fmt;
use std::fs;
use std::path::Path;

use rowser_layout::{LayoutError, TextContext};
use rowser_render::{PngError, encode_png};

use crate::content::{ContentError, render};
use crate::hit::RunPath;
use crate::page::PaintError;
use crate::sample::{SAMPLE_FONT, SAMPLE_HEIGHT, SAMPLE_WIDTH};

/// Why a real-content render run failed.
#[derive(Debug)]
pub(crate) enum RenderPageError {
    /// Reading the HTML file failed (bad path, permissions, IO, non-UTF-8).
    Read(std::io::Error),
    /// The layout stage rejected the font seam (the fixture font is
    /// committed and valid, so this signals an internal problem).
    Layout(LayoutError),
    /// The display-list glue's raster seam failed (see [`PaintError`]).
    Paint(PaintError),
    /// The PNG encoder failed (in practice only for impossible sizes).
    Encode(PngError),
    /// Writing the PNG file failed (bad path, permissions, disk).
    Write(std::io::Error),
    /// An internal inconsistency the content pipeline signalled (leg 24):
    /// the `--render` path never re-layouts, so an edited control naming a
    /// missing run can only mean the edit state and the page disagree (D35
    /// precedent: signal it, never silently drop it).
    Internal(RunPath),
}

impl fmt::Display for RenderPageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(err) => write!(f, "failed to read the HTML file: {err}"),
            Self::Layout(err) => write!(f, "{err}"),
            Self::Paint(err) => write!(f, "{err}"),
            Self::Encode(err) => write!(f, "PNG encoding failed: {err}"),
            Self::Write(err) => write!(f, "failed to write the screenshot file: {err}"),
            Self::Internal(path) => write!(
                f,
                "internal inconsistency: the edited control at path {path:?} \
                 no longer exists in the page"
            ),
        }
    }
}

impl std::error::Error for RenderPageError {}

/// Renders the HTML file at `html_path` to `png_path` as a PNG of the D24
/// gate canvas, and reports the result on stdout.
///
/// # Errors
///
/// Returns [`RenderPageError::Read`] if the file cannot be read,
/// [`RenderPageError::Layout`] if the layout stage fails,
/// [`RenderPageError::Paint`] if the display-list glue fails,
/// [`RenderPageError::Encode`] if encoding fails, or
/// [`RenderPageError::Write`] if the output cannot be written.
pub(crate) fn run(html_path: &Path, png_path: &Path) -> Result<(), RenderPageError> {
    let html = fs::read_to_string(html_path).map_err(RenderPageError::Read)?;
    let text = TextContext {
        font_data: SAMPLE_FONT,
        face_index: 0,
    };
    let fb = render(&html, SAMPLE_WIDTH, SAMPLE_HEIGHT, &text).map_err(|err| match err {
        ContentError::Layout(err) => RenderPageError::Layout(err),
        ContentError::Paint(err) => RenderPageError::Paint(err),
        ContentError::StaleOverride(path) => RenderPageError::Internal(path),
    })?;
    let png = encode_png(&fb).map_err(RenderPageError::Encode)?;
    fs::write(png_path, png).map_err(RenderPageError::Write)?;
    println!(
        "rowser-app rendered {} to {} ({}x{})",
        html_path.display(),
        png_path.display(),
        SAMPLE_WIDTH,
        SAMPLE_HEIGHT
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_render::{Color, Framebuffer};

    /// The box-model fixture site-smoke slot (compile-time embed, D28's
    /// hermetic policy: no runtime IO in tests).
    const STYLES_HTML: &str = include_str!("../../../fixtures/site-smoke/styles.html");
    /// The committed real-content reference (D35): generated from this
    /// pipeline over [`STYLES_HTML`] at the gate canvas and byte-compared
    /// by the verify.sh gate and the test below.
    const REFERENCE: &[u8] = include_bytes!("../../../fixtures/screenshots/styles-page.png");

    /// Renders `STYLES_HTML` through the full pipeline to a framebuffer
    /// (the shared content pipeline, leg 17/D36).
    fn render_styles() -> Framebuffer {
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        render(STYLES_HTML, SAMPLE_WIDTH, SAMPLE_HEIGHT, &text)
            .expect("the fixture font is valid; the pipeline must not fail")
    }

    #[test]
    fn should_match_the_committed_reference_png() {
        assert_eq!(
            encode_png(&render_styles()).expect("encoding must not fail"),
            REFERENCE,
            "the real-content render changed; refresh fixtures/screenshots/styles-page.png \
             deliberately (D24/D35) if the change is intended"
        );
    }

    #[test]
    fn should_paint_the_box_model_fixture_pixels() {
        // Geometry derived by hand from the fixture's cascade: body margin
        // 0; h1 (16 px, no UA margins in v0) occupies y [0, 16); div.box:
        // margin 20, 2 px solid border, 10 px padding, 200 px content, and
        // text that wraps to two lines (~206 px in 200 px) -> 32 px content
        // height -> border box (20, 36, 224, 56) with background #eef and
        // border #333. Mapped-glyph ink ('A', 'C') lands on the first line
        // only; the second line ("…box model.") is unmapped.
        let fb = render_styles();
        // Inside the box (content area): the #eef background.
        assert_eq!(fb.pixel(100, 50), Some(Color::new(238, 238, 255, 255)));
        // The top border strip at the border box's top-left corner.
        assert_eq!(fb.pixel(20, 36), Some(Color::new(51, 51, 51, 255)));
        // The right border strip: x 242..244, y 38..74.
        assert_eq!(fb.pixel(242, 50), Some(Color::new(51, 51, 51, 255)));
        // Outside the box and above it: untouched white canvas.
        assert_eq!(fb.pixel(300, 300), Some(Color::WHITE));
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
    }
}
