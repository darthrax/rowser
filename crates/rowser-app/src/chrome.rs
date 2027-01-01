//! The window chrome geometry (leg 148, docs/decisions.md D156).
//!
//! The chrome architecture decision: the window chrome is **winit-drawn
//! through the existing framebuffer/raster path** — the band occupies the
//! window's top rows and the page viewport is the surface minus the band
//! (the browser shape: the viewport starts below the chrome; content never
//! hides under it). The alternatives rejected: the egui overlay (the heavy
//! dependency + the custom winit/wgpu event-loop integration risk + the
//! from-scratch Tier-C discipline — the chrome drawing is browser-shell
//! semantics, our code) and the overlay band (the page content would hide
//! under the chrome and the scroll range would include the hidden region —
//! semantically wrong).
//!
//! The band v0 is a **draw-only foundation**: a fixed-height strip of the
//! band color — no interactive content. The first consumer (the tab strip /
//! the navigation controls) rides the next leg; the geometry seam
//! ([`BAND_HEIGHT_PX`], [`band_rect`], [`page_region_height`],
//! [`paint_band`]) is the foundation every consumer rides. The production
//! window wires the constant; the test helpers ride a zero band (the
//! injection-seam shape — the existing pins keep their geometry; the band
//! pins ride the constant explicitly).

use rowser_render::{Color, Framebuffer, Rect};

/// The production chrome band height in pixels (the tab-strip scale — the
/// D156 design value; the test helpers ride a zero band).
pub(crate) const BAND_HEIGHT_PX: u32 = 28;

/// The band color: the neutral light toolbar gray (the D156 design value —
/// the light default posture; the dark-mode ride is a recorded refinement).
#[must_use]
pub(crate) fn band_color() -> Color {
    Color::new(240, 240, 240, 255)
}

/// The band's rect over a `surface_width`-wide window: the top `band` rows.
#[must_use]
pub(crate) fn band_rect(surface_width: u32, band: u32) -> Rect {
    Rect::new(0, 0, surface_width, band)
}

/// The page region's height — the window rows below the band — or `None`
/// when the surface carries no page extent (the degenerate shape: the
/// windowed path keeps the last frame, the D48 posture extends).
#[must_use]
pub(crate) fn page_region_height(surface_height: u32, band: u32) -> Option<u32> {
    surface_height
        .checked_sub(band)
        .filter(|height| *height > 0)
}

/// Paints the band rows over the presented framebuffer (the top `band`
/// rows of a `surface_width`-wide buffer). A zero band is a no-op — the
/// band-0 geometry is the pre-chrome shape exactly.
pub(crate) fn paint_band(fb: &mut Framebuffer, surface_width: u32, band: u32) {
    if band == 0 {
        return;
    }
    fb.fill_rect(band_rect(surface_width, band), band_color());
}

// --- The nav controls (leg 149, D157) ---------------------------------------
//
// The band's first consumer: the back/forward buttons (features.md C3's
// back/forward half). The buttons ride the band's left edge (the browser
// convention); the hit targets are the whole button rects (the forgiving
// browser shape — the whole button is clickable); the arrows are
// pixel-art triangles (the from-scratch Tier-C discipline — no widget
// stack). The enabled state rides the session stack (the window layer
// computes it; the band paints it).

/// The nav button's width in px (the D157 design value — the band is 28
/// px; the buttons ride the band's vertical center at 20 px).
pub(crate) const NAV_BUTTON_SIZE: u32 = 20;
/// The left margin + the gap between the two nav buttons (the D157 design
/// values — the back button rides the margin; the forward button rides
/// the margin + the button + the gap).
pub(crate) const NAV_MARGIN: u32 = 4;
pub(crate) const NAV_GAP: u32 = 4;
/// The arrow glyph's size (the D157 design value — the pixel-art triangle
/// inset inside the button rect; the scanline steps 1 px per row from the
/// tip rows to the center rows).
pub(crate) const NAV_ARROW_SIZE: u32 = 12;

/// The band's nav-control hit target (leg 149, D157): the first
/// chrome-band consumer's click resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChromeTarget {
    /// The back button — the session cursor moves backward.
    Back,
    /// The forward button — the session cursor moves forward.
    Forward,
}

/// The enabled arrow color (the dark toolbar gray — the D157 design value).
#[must_use]
pub(crate) fn nav_arrow_enabled() -> Color {
    Color::new(60, 60, 60, 255)
}

/// The disabled arrow color (the light toolbar gray — the D157 design
/// value — the disabled button stays visible but recedes).
#[must_use]
pub(crate) fn nav_arrow_disabled() -> Color {
    Color::new(190, 190, 190, 255)
}

/// The nav button's rect for `target` over a `band`-tall band: the whole
/// button rides the hit + the draw (the browser shape — the forgiving hit
/// area). The buttons ride the band's vertical center.
fn nav_button_rect(target: ChromeTarget, band: u32) -> Rect {
    let x = match target {
        ChromeTarget::Back => NAV_MARGIN,
        ChromeTarget::Forward => NAV_MARGIN + NAV_BUTTON_SIZE + NAV_GAP,
    };
    let y = band.saturating_sub(NAV_BUTTON_SIZE) / 2;
    Rect::new(x as i32, y as i32, NAV_BUTTON_SIZE, NAV_BUTTON_SIZE)
}

/// Resolves a window point inside the band onto a nav control (leg 149,
/// D157): `None` outside the band's buttons (the gap, the margins, and
/// the rows below the buttons — the document mapping rides those) or on a
/// zero band (the injection-seam posture). The rects are half-open
/// (`[x0, x1) × [y0, y1)`).
#[must_use]
pub(crate) fn band_target_at(win_x: f64, win_y: f64, band: u32) -> Option<ChromeTarget> {
    if band == 0 {
        return None;
    }
    [ChromeTarget::Back, ChromeTarget::Forward]
        .into_iter()
        .find(|target| {
            let rect = nav_button_rect(*target, band);
            win_x >= rect.x as f64
                && win_x < (rect.x + rect.width as i32) as f64
                && win_y >= rect.y as f64
                && win_y < (rect.y + rect.height as i32) as f64
        })
}

/// Paints the nav controls over the presented framebuffer (leg 149,
/// D157): the back/forward arrows in the enabled/disabled colors. A zero
/// band is a no-op — the band-0 geometry is the pre-chrome shape exactly
/// (the injection-seam posture extends).
pub(crate) fn paint_nav_controls(
    fb: &mut Framebuffer,
    band: u32,
    back_enabled: bool,
    forward_enabled: bool,
) {
    if band == 0 {
        return;
    }
    // The arrow boxes inset inside the button rects (the button rides the
    // band's vertical center; the arrow rides the button's center).
    let inset = (NAV_BUTTON_SIZE - NAV_ARROW_SIZE) / 2;
    let y0 = band.saturating_sub(NAV_BUTTON_SIZE) / 2 + inset;
    let x_back = NAV_MARGIN + inset;
    let x_forward = NAV_MARGIN + NAV_BUTTON_SIZE + NAV_GAP + inset;
    // The back arrow points left; the forward arrow points right (the
    // browser convention).
    paint_arrow(fb, x_back, y0, back_enabled, false);
    paint_arrow(fb, x_forward, y0, forward_enabled, true);
}

/// Paints one pixel-art arrow triangle over the framebuffer (leg 149,
/// D157): the rows' widths step 1 px per row from the tip rows to the
/// center (the triangle's scanline shape — the tip row is 1 px wide, the
/// center rows full width); `right` mirrors the apex (the left arrow's
/// apex rides its right edge, the right arrow's its left edge).
fn paint_arrow(fb: &mut Framebuffer, x: u32, y: u32, enabled: bool, right: bool) {
    let color = if enabled {
        nav_arrow_enabled()
    } else {
        nav_arrow_disabled()
    };
    for row in 0..NAV_ARROW_SIZE {
        // The scanline's distance from the arrow's vertical center — the
        // row's inset (0 at the center rows, full at the tip rows).
        let distance = if 2 * row + 1 > NAV_ARROW_SIZE {
            2 * row + 1 - NAV_ARROW_SIZE
        } else {
            NAV_ARROW_SIZE - 2 * row - 1
        };
        let width = NAV_ARROW_SIZE - distance;
        let x0 = if right { x } else { x + distance };
        fb.fill_rect(Rect::new(x0 as i32, (y + row) as i32, width, 1), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_carry_the_recorded_band_geometry() {
        // The D156 design values: the 28 px tab-strip-scale band + the
        // neutral light toolbar gray.
        assert_eq!(BAND_HEIGHT_PX, 28, "the band height is the design value");
        assert_eq!(
            band_color(),
            Color::new(240, 240, 240, 255),
            "the band color is the design value"
        );
        assert_eq!(
            band_rect(640, 28),
            Rect::new(0, 0, 640, 28),
            "the band rect spans the window's top rows"
        );
    }

    #[test]
    fn should_report_the_page_region_below_the_band() {
        assert_eq!(
            page_region_height(360, 28),
            Some(332),
            "the page region is the surface minus the band"
        );
        assert_eq!(
            page_region_height(360, 0),
            Some(360),
            "a zero band leaves the full surface"
        );
        assert_eq!(
            page_region_height(28, 28),
            None,
            "a surface exactly the band height carries no page extent"
        );
        assert_eq!(
            page_region_height(20, 28),
            None,
            "a surface shorter than the band is degenerate"
        );
    }

    #[test]
    fn should_paint_the_band_rows_with_the_band_color() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, 28);
        let band = band_color();
        assert_eq!(fb.pixel(0, 0), Some(band), "the band's top-left row");
        assert_eq!(fb.pixel(320, 27), Some(band), "the band's last row");
        assert_eq!(
            fb.pixel(639, 27),
            Some(band),
            "the band spans the full width"
        );
        assert_eq!(
            fb.pixel(320, 28),
            Some(Color::TRANSPARENT),
            "the row below the band is untouched"
        );
    }

    #[test]
    fn should_keep_the_band_0_geometry_as_a_no_op() {
        // The band-0 shape is the pre-chrome geometry exactly — the test
        // helpers and the headless paths ride it.
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, 0);
        assert_eq!(
            fb.pixel(320, 0),
            Some(Color::TRANSPARENT),
            "a zero band paints nothing"
        );
    }

    // --- The nav controls (leg 149, D157) -----------------------------------
    //
    // The band's first consumer: the back/forward buttons (features.md
    // C3's back/forward half). The hit targets ride the whole button
    // rects (the forgiving browser shape); the arrows are pixel-art
    // triangles in the enabled/disabled colors from the session-stack
    // state (the window layer computes it; the band paints it).

    #[test]
    fn should_resolve_band_clicks_onto_the_nav_buttons() {
        // The button rects: back (4, 4, 20, 20), forward (28, 4, 20, 20)
        // — half-open intervals; the gap, the margins, and the rows below
        // the band resolve to nothing (the document mapping rides those).
        assert_eq!(
            band_target_at(10.0, 10.0, BAND_HEIGHT_PX),
            Some(ChromeTarget::Back),
            "the back button's rect"
        );
        assert_eq!(
            band_target_at(35.0, 10.0, BAND_HEIGHT_PX),
            Some(ChromeTarget::Forward),
            "the forward button's rect"
        );
        // The edges ride the half-open shape.
        assert_eq!(
            band_target_at(4.0, 4.0, BAND_HEIGHT_PX),
            Some(ChromeTarget::Back),
            "the back button's top-left edge"
        );
        assert_eq!(
            band_target_at(28.0, 10.0, BAND_HEIGHT_PX),
            Some(ChromeTarget::Forward),
            "the forward button's left edge"
        );
        assert_eq!(
            band_target_at(24.0, 10.0, BAND_HEIGHT_PX),
            None,
            "the back button's right edge is the gap"
        );
        // The gap + the margins + below the band resolve to nothing.
        assert_eq!(
            band_target_at(26.0, 10.0, BAND_HEIGHT_PX),
            None,
            "the gap between the buttons"
        );
        assert_eq!(
            band_target_at(2.0, 10.0, BAND_HEIGHT_PX),
            None,
            "the left margin"
        );
        assert_eq!(
            band_target_at(100.0, 10.0, BAND_HEIGHT_PX),
            None,
            "right of the buttons"
        );
        assert_eq!(
            band_target_at(10.0, 30.0, BAND_HEIGHT_PX),
            None,
            "below the band"
        );
        // A zero band carries no controls (the injection-seam posture).
        assert_eq!(band_target_at(10.0, 10.0, 0), None, "a zero band is inert");
    }

    #[test]
    fn should_paint_the_nav_arrows_with_the_enabled_and_disabled_colors() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX);
        // Back enabled (dark), forward disabled (light).
        paint_nav_controls(&mut fb, BAND_HEIGHT_PX, true, false);
        // The back arrow's wide center row (row 6 — the scanline's widest)
        // carries the enabled color; the forward arrow's carries the
        // disabled color.
        assert_eq!(
            fb.pixel(14, 14),
            Some(nav_arrow_enabled()),
            "the enabled back arrow"
        );
        assert_eq!(
            fb.pixel(38, 14),
            Some(nav_arrow_disabled()),
            "the disabled forward arrow"
        );
        // The tip row (row 0 — 1 px wide at the right edge for the back
        // arrow) rides the enabled color too.
        assert_eq!(
            fb.pixel(19, 8),
            Some(nav_arrow_enabled()),
            "the back arrow's tip row"
        );
        // The gap between the buttons keeps the band color.
        assert_eq!(
            fb.pixel(26, 14),
            Some(band_color()),
            "the gap rides the band"
        );
        // The disabled arrow stays visible (the light color differs from
        // the enabled dark).
        assert_ne!(
            nav_arrow_enabled(),
            nav_arrow_disabled(),
            "the enabled/disabled colors differ"
        );
    }

    #[test]
    fn should_keep_the_band_0_nav_controls_as_a_no_op() {
        // The band-0 shape (the test helpers + the headless-windowed
        // state) paints no controls — the injection-seam posture extends.
        let mut fb = Framebuffer::new(640, 360);
        paint_nav_controls(&mut fb, 0, true, true);
        assert_eq!(
            fb.pixel(14, 14),
            Some(Color::TRANSPARENT),
            "a zero band paints no controls"
        );
    }
}
