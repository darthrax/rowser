//! The embedded default start page (leg 42, docs/decisions.md D50).
//!
//! The windowed entry presents this page through the real content pipeline
//! (parse -> style -> layout -> display list -> raster) when no HTML file is
//! given as a positional argument — the D36-recorded "deliberate
//! default-render switch". The D24 placeholder page (`crate::sample`) stays
//! the byte-compared `--screenshot` reference; this page is windowed-only.
//!
//! The document is fixed, deterministic, and written against the v0 engine
//! vocabulary the fixture suite pinned (legs 26–39, D44): stacked block
//! bands with `background`/`padding`/`margin`/`border` (solid shorthand),
//! fixed geometry at the 640 px gate canvas, no UA margins (explicit
//! spacing), and — because the production font seam still carries the
//! hermetic fixture font (D28; per-face `FontSystem` matching is the
//! recorded refinement) — only the mapped uppercase glyphs (A/B/C) carry
//! ink; lowercase copy paints advance-only. It is taller than the 360 px
//! gate canvas on purpose: the default page is scrollable (D37) and
//! re-lays out on resize (D48) like any real page.

/// The embedded start page's HTML source (D50). Fixed content: the same
/// document renders identically on every host (the deterministic pipeline
/// + fixture font keep it machine-independent, D24/D30).
pub(crate) const HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser start</title>
<style>
  body { margin: 0 }
  .site-header { background: #1a237e; color: #ffffff; padding: 16px 20px }
  .site-header h1 { font-size: 28px; margin: 0 }
  .site-header p { font-size: 14px; margin: 4px 0 0 }
  .content { padding: 20px }
  .panel { background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }
  .panel h2 { font-size: 20px; margin: 0 0 8px }
  .panel p { font-size: 14px; margin: 0 }
  .site-footer { background: #263238; color: #ffffff; padding: 12px 20px }
  .site-footer p { font-size: 12px; margin: 0 }
</style>
</head>
<body>
<header class="site-header">
  <h1>ABC</h1>
  <p>ABC ABC</p>
</header>
<main class="content">
  <section class="panel">
    <h2>ABC</h2>
    <p>ABC</p>
  </section>
  <section class="panel">
    <h2>ABC</h2>
    <p>ABC ABC</p>
  </section>
  <section class="panel">
    <h2>ABC</h2>
    <p>ABC</p>
  </section>
</main>
<footer class="site-footer">
  <p>ABC</p>
</footer>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content;
    use crate::sample::{SAMPLE_FONT, SAMPLE_HEIGHT, SAMPLE_WIDTH};
    use crate::scroll::ScrollState;
    use rowser_layout::TextContext;
    use rowser_render::{Color, Framebuffer};

    /// The page's pinned palette — every value measured from the rendered
    /// page (measure-before-derive, D39 precedent): the header/footer band
    /// fills, the panel fill and border ring, and the ink colors.
    const HEADER: Color = Color::new(26, 35, 126, 255);
    const PANEL: Color = Color::new(232, 234, 246, 255);
    const RING: Color = Color::new(159, 168, 218, 255);
    const FOOTER: Color = Color::new(38, 50, 56, 255);
    const WHITE: Color = Color::new(255, 255, 255, 255);
    const BLACK: Color = Color::new(0, 0, 0, 255);

    /// The production font seam: the committed deterministic fixture font
    /// (D28 test-font policy).
    fn fixture_text() -> TextContext<'static> {
        TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        }
    }

    /// The default page rasterized at the gate canvas from the top.
    fn render_top() -> Framebuffer {
        content::render(HTML, SAMPLE_WIDTH, SAMPLE_HEIGHT, &fixture_text())
            .expect("the fixed default page must never fail the pipeline")
    }

    #[test]
    fn should_paint_the_header_band_and_its_white_title_ink() {
        // The header band fills y 0..77 at the full width (padding 16 +
        // 28 px h1 line + 4 + 14 px p line + 16); the white h1 "ABC"
        // (28 px) and the white p line carry ink inside it.
        let fb = render_top();
        assert_eq!(fb.pixel(5, 5), Some(HEADER));
        assert_eq!(fb.pixel(320, 40), Some(HEADER));
        // h1 ink: the A stem's white core at the pen-20 offset; the p
        // line's white core one row band below.
        assert_eq!(fb.pixel(22, 25), Some(WHITE));
        assert_eq!(fb.pixel(21, 54), Some(WHITE));
    }

    #[test]
    fn should_paint_the_panels_their_rings_and_the_gaps_between_them() {
        // Three stacked panels (border 1 + padding 12/16 + 20 px h2 line +
        // 8 + 14 px p line + 12 + border 1 = 68 tall) under main's 20 px
        // padding, 16 px margin-bottom gaps: ring corners at the border
        // offset, panel fill between them, white in the gaps, and the
        // black h2 ink at the border+padding pen.
        let fb = render_top();
        assert_eq!(fb.pixel(20, 98), Some(RING));
        assert_eq!(fb.pixel(619, 333), Some(RING));
        assert_eq!(fb.pixel(300, 110), Some(PANEL));
        assert_eq!(fb.pixel(300, 174), Some(WHITE));
        assert_eq!(fb.pixel(38, 120), Some(BLACK));
    }

    #[test]
    fn should_reveal_the_footer_band_when_scrolled_to_the_bottom() {
        // The page is 406 px tall (header 78 + main 292 + footer 36) —
        // taller than the 360 px canvas on purpose: the initial scroll
        // clamps to the 46 px range, and the footer band (doc y 370..405)
        // lands at canvas y 324..359 with its white 12 px p ink.
        let page = content::build(HTML, SAMPLE_WIDTH, &fixture_text())
            .expect("the fixed default page must never fail the pipeline");
        assert_eq!(page.content_height(), 406.0);
        let mut scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        assert!(scroll.scroll_to(100_000.0));
        assert_eq!(scroll.offset(), 46.0);
        let fb = content::raster(&page, scroll.offset(), SAMPLE_WIDTH, SAMPLE_HEIGHT);
        assert_eq!(fb.pixel(5, 323), Some(WHITE));
        assert_eq!(fb.pixel(5, 324), Some(FOOTER));
        assert_eq!(fb.pixel(5, 340), Some(FOOTER));
        assert_eq!(fb.pixel(5, 359), Some(FOOTER));
        assert_eq!(fb.pixel(21, 340), Some(WHITE));
        assert_eq!(fb.pixel(300, 320), Some(WHITE));
    }
}
