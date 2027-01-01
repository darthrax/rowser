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
}
