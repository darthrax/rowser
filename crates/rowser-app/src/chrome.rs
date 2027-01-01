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
//! The band v0 is the **draw-only foundation**: a fixed-height strip of
//! the band color — no interactive content of its own. The consumers
//! ride the geometry seam ([`BAND_HEIGHT_PX`], [`band_rect`],
//! [`page_region_height`], [`paint_band`]): the nav controls (D157),
//! the omnibox (D158), the suggestion panel (D159), and the theme
//! colors (D161 — [`Theme`] + the themed band/arrow paints). The
//! production window wires the constant; the test helpers ride a zero
//! band (the injection-seam shape — the existing pins keep their
//! geometry; the band pins ride the constant explicitly).

use rowser_render::{Color, Framebuffer, Rect};

/// The production chrome band height in pixels (the tab-strip scale — the
/// D156 design value; the test helpers ride a zero band).
pub(crate) const BAND_HEIGHT_PX: u32 = 28;

/// The chrome theme vocabulary (leg 153, D161 — features.md C11's theme
/// item): the settings store's opaque theme value decodes here (the
/// D160 posture — the typed consumers decode at their wiring). [`Theme::Light`
/// is the default (the pre-theme posture — the unset setting rides it;
/// the unknown value fails closed to it — the caller reports).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Theme {
    /// The light theme — the neutral light toolbar gray (the D156
    /// design value; the default).
    #[default]
    Light,
    /// The dark theme — the dark toolbar gray + the lightened control
    /// colors (the D161 design values — the arrows stay readable over
    /// the dark band; the omnibox + the suggestion panel keep the light
    /// palette — the white input/panel reads against the dark band, and
    /// their theming rides a recorded refinement).
    Dark,
}

impl Theme {
    /// Decodes the settings store's theme value (ASCII case-insensitive
    /// `light`/`dark`; surrounding whitespace never rides meaningful —
    /// the D160 posture's sibling). `None` for an unknown or empty
    /// value (the caller reports + rides the default — the D26
    /// posture).
    #[must_use]
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("light") {
            Some(Self::Light)
        } else if trimmed.eq_ignore_ascii_case("dark") {
            Some(Self::Dark)
        } else {
            None
        }
    }
}

/// The band color for `theme` (the D156/D161 design values — the light
/// default posture; the dark theme rides the dark toolbar gray).
#[must_use]
pub(crate) fn band_color(theme: Theme) -> Color {
    match theme {
        Theme::Light => Color::new(240, 240, 240, 255),
        Theme::Dark => Color::new(40, 40, 40, 255),
    }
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
/// rows of a `surface_width`-wide buffer) in `theme`'s band color (the
/// D161 consumer). A zero band is a no-op — the band-0 geometry is the
/// pre-chrome shape exactly.
pub(crate) fn paint_band(fb: &mut Framebuffer, surface_width: u32, band: u32, theme: Theme) {
    if band == 0 {
        return;
    }
    fb.fill_rect(band_rect(surface_width, band), band_color(theme));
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
    /// The omnibox — the address-bar input surface (leg 150, D158 —
    /// features.md C2's input slice): the click focuses the band's text
    /// input over the window layer's omnibox state.
    Omnibox,
}

/// The enabled arrow color for `theme` (the D157/D161 design values —
/// the dark toolbar gray on the light band; the light gray on the dark
/// band, where the enabled arrow stays readable).
#[must_use]
pub(crate) fn nav_arrow_enabled(theme: Theme) -> Color {
    match theme {
        Theme::Light => Color::new(60, 60, 60, 255),
        Theme::Dark => Color::new(200, 200, 200, 255),
    }
}

/// The disabled arrow color for `theme` (the D157/D161 design values —
/// the disabled button stays visible but recedes: the light toolbar gray
/// on the light band, the mid gray on the dark band).
#[must_use]
pub(crate) fn nav_arrow_disabled(theme: Theme) -> Color {
    match theme {
        Theme::Light => Color::new(190, 190, 190, 255),
        Theme::Dark => Color::new(110, 110, 110, 255),
    }
}

/// The nav button's rect for `target` over a `band`-tall band: the whole
/// button rides the hit + the draw (the browser shape — the forgiving hit
/// area). The buttons ride the band's vertical center.
fn nav_button_rect(target: ChromeTarget, band: u32) -> Rect {
    let x = match target {
        ChromeTarget::Back => NAV_MARGIN,
        ChromeTarget::Forward => NAV_MARGIN + NAV_BUTTON_SIZE + NAV_GAP,
        // The omnibox rides its own stretch rect (omnibox_rect) — the
        // nav-button iteration in band_target_at never passes it here;
        // the arm keeps the match exhaustive without a panic path.
        ChromeTarget::Omnibox => NAV_MARGIN,
    };
    let y = band.saturating_sub(NAV_BUTTON_SIZE) / 2;
    Rect::new(x as i32, y as i32, NAV_BUTTON_SIZE, NAV_BUTTON_SIZE)
}

/// Resolves a window point inside the band onto a nav control (leg 149,
/// D157; the omnibox variant rides leg 150, D158): `None` outside the
/// band's controls (the gap, the margins, and the rows below the controls
/// — the document mapping rides those) or on a zero band (the
/// injection-seam posture). The rects are half-open
/// (`[x0, x1) × [y0, y1)`).
#[must_use]
pub(crate) fn band_target_at(
    win_x: f64,
    win_y: f64,
    band: u32,
    surface_width: u32,
) -> Option<ChromeTarget> {
    if band == 0 {
        return None;
    }
    if let Some(target) = [ChromeTarget::Back, ChromeTarget::Forward]
        .into_iter()
        .find(|target| {
            let rect = nav_button_rect(*target, band);
            win_x >= rect.x as f64
                && win_x < (rect.x + rect.width as i32) as f64
                && win_y >= rect.y as f64
                && win_y < (rect.y + rect.height as i32) as f64
        })
    {
        return Some(target);
    }
    // The omnibox (leg 150, D158): the stretched address-bar rect — the
    // click focuses the band's text input over the window layer.
    if let Some(rect) = omnibox_rect(band, surface_width)
        && win_x >= rect.x as f64
        && win_x < (rect.x + rect.width as i32) as f64
        && win_y >= rect.y as f64
        && win_y < (rect.y + rect.height as i32) as f64
    {
        return Some(ChromeTarget::Omnibox);
    }
    None
}

/// Paints the nav controls over the presented framebuffer (leg 149,
/// D157): the back/forward arrows in the enabled/disabled colors for
/// `theme` (the D161 consumer). A zero band is a no-op — the band-0
/// geometry is the pre-chrome shape exactly (the injection-seam posture
/// extends).
pub(crate) fn paint_nav_controls(
    fb: &mut Framebuffer,
    band: u32,
    back_enabled: bool,
    forward_enabled: bool,
    theme: Theme,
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
    paint_arrow(fb, x_back, y0, back_enabled, false, theme);
    paint_arrow(fb, x_forward, y0, forward_enabled, true, theme);
}

/// Paints one pixel-art arrow triangle over the framebuffer (leg 149,
/// D157): the rows' widths step 1 px per row from the tip rows to the
/// center (the triangle's scanline shape — the tip row is 1 px wide, the
/// center rows full width); `right` mirrors the apex (the left arrow's
/// apex rides its right edge, the right arrow's its left edge); the
/// colors ride `theme` (the D161 consumer).
fn paint_arrow(fb: &mut Framebuffer, x: u32, y: u32, enabled: bool, right: bool, theme: Theme) {
    let color = if enabled {
        nav_arrow_enabled(theme)
    } else {
        nav_arrow_disabled(theme)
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

// --- The omnibox (leg 150, D158) ----------------------------------------------
//
// The band's second consumer: the address-bar input surface
// (features.md C2's input slice). The box stretches from the nav
// buttons' right edge to the band's right margin (the browser shape —
// the address bar fills the remaining band width); the entered text
// paints over the box with the band's own pixel-art glyph surface
// (`crate::band_font` — the from-scratch Tier-C shell-UI discipline;
// the hermetic page font (D28) maps only A/B/C/ä and the band never
// rides the headless gate references). The caret rides the focus state;
// the window layer owns the text buffer + the focus state (this module
// stays pure geometry + paint).

/// The omnibox box's height in px (the D158 design value — the box rides
/// the band's vertical center, 2 px shorter than the nav buttons).
pub(crate) const OMNIBOX_HEIGHT: u32 = 18;
/// The omnibox box's left edge: the nav controls' right edge + the gap
/// (the D158 design value — 4 + 20 + 4 + 20 + 4 = 52).
pub(crate) const OMNIBOX_LEFT: u32 = NAV_MARGIN + 2 * NAV_BUTTON_SIZE + 2 * NAV_GAP;
/// The omnibox box's right margin (the D158 design value — the nav
/// button's left margin rides; the box stops short of the window edge).
pub(crate) const OMNIBOX_RIGHT_MARGIN: u32 = NAV_MARGIN;
/// The omnibox text's inner padding on both sides (the D158 design
/// value — the text + the caret inset from the box's borders).
pub(crate) const OMNIBOX_PAD_X: u32 = 4;
/// The omnibox text's paint scale (the D158 design value — the 3x5 grid
/// at scale 2 is the 6x10 px readable shape inside the 18 px box).
pub(crate) const OMNIBOX_TEXT_SCALE: u32 = 2;

/// The omnibox box's fill color (the D158 design value — white; the
/// browser address bar's shape over the light band).
#[must_use]
pub(crate) fn omnibox_fill() -> Color {
    Color::new(255, 255, 255, 255)
}

/// The omnibox box's border color (the D158 design value — the mid
/// toolbar gray; the focus highlight rides a recorded refinement).
#[must_use]
pub(crate) fn omnibox_border() -> Color {
    Color::new(120, 120, 120, 255)
}

/// The omnibox text + the caret's color (the D158 design value — the
/// dark toolbar gray; the enabled nav arrow's sibling).
#[must_use]
pub(crate) fn omnibox_text_color() -> Color {
    Color::new(60, 60, 60, 255)
}

/// The omnibox box's rect over a `band`-tall band on a `surface_width`
/// -wide window: the stretch rect from [`OMNIBOX_LEFT`] to the right
/// margin, riding the band's vertical center. `None` on a zero band or
/// when the window is too narrow to carry the box (the degenerate shape
/// — the narrow window's band keeps the nav controls only).
#[must_use]
pub(crate) fn omnibox_rect(band: u32, surface_width: u32) -> Option<Rect> {
    if band == 0 {
        return None;
    }
    let width = surface_width.saturating_sub(OMNIBOX_LEFT + OMNIBOX_RIGHT_MARGIN);
    if width == 0 {
        return None;
    }
    let y = band.saturating_sub(OMNIBOX_HEIGHT) / 2;
    Some(Rect::new(
        OMNIBOX_LEFT as i32,
        y as i32,
        width,
        OMNIBOX_HEIGHT,
    ))
}

/// Paints the omnibox over the presented framebuffer (leg 150, D158):
/// the white box + the border + `text` over the band's pixel-art glyph
/// surface + the caret when `focused`. The text scrolls to keep the
/// caret (the text end) visible — the leading glyphs scroll out when the
/// text overflows the box (the browser shape — the caret stays visible).
/// A zero band or a too-narrow window is a no-op (the degenerate shape
/// rides the geometry guard).
pub(crate) fn paint_omnibox(
    fb: &mut Framebuffer,
    band: u32,
    surface_width: u32,
    text: &str,
    focused: bool,
) {
    let Some(rect) = omnibox_rect(band, surface_width) else {
        return;
    };
    let fill = omnibox_fill();
    fb.fill_rect(rect, fill);
    // The 1 px border: the four edges ride the border color.
    let border = omnibox_border();
    let right_edge = rect.x + rect.width as i32 - 1;
    let bottom_edge = rect.y + rect.height as i32 - 1;
    fb.fill_rect(Rect::new(rect.x, rect.y, rect.width, 1), border);
    fb.fill_rect(Rect::new(rect.x, bottom_edge, rect.width, 1), border);
    fb.fill_rect(Rect::new(rect.x, rect.y, 1, rect.height), border);
    fb.fill_rect(Rect::new(right_edge, rect.y, 1, rect.height), border);
    // The text band: vertically centered in the box, inset by the
    // padding; the clip rides the inner right edge.
    let scale = OMNIBOX_TEXT_SCALE;
    let text_height = crate::band_font::GLYPH_HEIGHT * scale;
    let text_y = (rect.y + (OMNIBOX_HEIGHT.saturating_sub(text_height) / 2) as i32) as u32;
    let text_x = (rect.x + OMNIBOX_PAD_X as i32) as u32;
    let clip_right = (right_edge - OMNIBOX_PAD_X as i32) as u32;
    if clip_right <= text_x {
        return;
    }
    let advance = crate::band_font::advance(scale);
    let total = text.chars().count() as u32;
    let inner = clip_right - text_x;
    // The tail view (the D158 design decision): the leading glyphs
    // scroll out so the caret (the text end) stays visible.
    // A zero advance (the degenerate scale) carries no glyphs — the
    // checked division keeps the degenerate shape at zero.
    let visible = inner.checked_div(advance).unwrap_or(0);
    let skip = total.saturating_sub(visible) as usize;
    let visible_text: String = text.chars().skip(skip).collect();
    crate::band_font::blit_text(
        fb,
        text_x,
        text_y,
        &visible_text,
        omnibox_text_color(),
        scale,
        clip_right,
    );
    // The caret (the focus shape): the 1-grid-px bar after the last
    // visible glyph, clamped inside the clip.
    if focused {
        let visible_count = visible_text.chars().count() as u32;
        let mut caret_x = if visible_count == 0 {
            text_x
        } else {
            text_x + visible_count * advance - crate::band_font::GLYPH_GAP * scale
        };
        caret_x = caret_x.min(clip_right.saturating_sub(scale));
        if caret_x >= text_x {
            fb.fill_rect(
                Rect::new(caret_x as i32, text_y as i32, scale, text_height),
                omnibox_text_color(),
            );
        }
    }
}

// --- The omnibox suggestions (leg 151, D159) ----------------------------------
//
// The C4 second half ("visited state feeds omnibox suggestions"): while
// the omnibox is focused, the suggestion panel rides below the band — the
// visit history + the bookmarks matching the entered buffer (the window
// layer owns the list; this module stays pure geometry + paint). The panel
// overlays the page region's top rows (the browser shape — the dropdown
// rides over the content); the rows tile the panel exactly (the hit + the
// draw share the rects); the text rides the band's pixel-art glyph surface
// (the D158 ride).

/// The suggestion row's height in px (the D159 design value — the scale-2
/// glyph (10 px) + the 3 px top/bottom padding).
pub(crate) const SUGGESTION_ROW_HEIGHT: u32 = 16;
/// The suggestion list's row cap (the D159 design value — the panel stays
/// a short list; the capacity also rides the page region
/// ([`suggestion_capacity`])).
pub(crate) const SUGGESTION_MAX_ROWS: usize = 8;

/// The unselected suggestion row's fill color (the D159 design value —
/// white; the omnibox fill's sibling).
#[must_use]
pub(crate) fn suggestion_row_color() -> Color {
    Color::new(255, 255, 255, 255)
}

/// The selected suggestion row's highlight color (the D159 design value —
/// the light selection blue; the keyboard-selection shape).
#[must_use]
pub(crate) fn suggestion_row_selected_color() -> Color {
    Color::new(190, 215, 240, 255)
}

/// The suggestion panel's capacity: at most [`SUGGESTION_MAX_ROWS`] rows,
/// also capped by what fits the page region (the rows below the surface
/// never paint — the degenerate shape carries none).
#[must_use]
pub(crate) fn suggestion_capacity(surface_height: u32, band: u32) -> usize {
    let Some(height) = page_region_height(surface_height, band) else {
        return 0;
    };
    let fits = (height / SUGGESTION_ROW_HEIGHT) as usize;
    fits.min(SUGGESTION_MAX_ROWS)
}

/// The suggestion panel's rect: the omnibox's x/width starting at the
/// band's bottom edge, `rows` tall. `None` on a zero band, zero rows, or
/// a too-narrow window (the omnibox geometry guard rides).
#[must_use]
pub(crate) fn suggestion_panel_rect(band: u32, surface_width: u32, rows: usize) -> Option<Rect> {
    if rows == 0 {
        return None;
    }
    let omnibox = omnibox_rect(band, surface_width)?;
    let rows_u32 = u32::try_from(rows).ok()?;
    let height = rows_u32.checked_mul(SUGGESTION_ROW_HEIGHT)?;
    Some(Rect::new(omnibox.x, band as i32, omnibox.width, height))
}

/// One suggestion row's rect over the panel: the rows tile the panel
/// exactly (the hit + the draw share the shape).
fn suggestion_row_rect(panel: Rect, index: usize) -> Rect {
    let y = panel.y + index as i32 * SUGGESTION_ROW_HEIGHT as i32;
    Rect::new(panel.x, y, panel.width, SUGGESTION_ROW_HEIGHT)
}

/// Resolves a window point inside the suggestion panel onto a row index
/// (leg 151, D159): `None` outside the panel, on a zero band, or with
/// zero rows. The rows tile the panel exactly (the half-open shape — the
/// row seam rides the upper row's end / the lower row's start).
#[must_use]
pub(crate) fn suggestion_target_at(
    win_x: f64,
    win_y: f64,
    band: u32,
    surface_width: u32,
    rows: usize,
) -> Option<usize> {
    let panel = suggestion_panel_rect(band, surface_width, rows)?;
    if win_x < panel.x as f64
        || win_x >= (panel.x + panel.width as i32) as f64
        || win_y < panel.y as f64
        || win_y >= (panel.y + panel.height as i32) as f64
    {
        return None;
    }
    // The rows tile the panel exactly — the index stays inside; the min
    // keeps the fractional-dust shape fail-closed (the D130 class).
    let index = ((win_y - panel.y as f64) / SUGGESTION_ROW_HEIGHT as f64) as usize;
    Some(index.min(rows - 1))
}

/// Paints the suggestion panel over the presented framebuffer (leg 151,
/// D159): the rows tile the panel under the band — the unselected rows
/// ride the plain fill, the selected row rides the highlight; the URL
/// text rides the band's pixel-art glyph surface (the D158 ride) clipped
/// to the panel. A zero band, an empty list, or a too-narrow window is a
/// no-op (the injection-seam posture extends).
pub(crate) fn paint_suggestions(
    fb: &mut Framebuffer,
    band: u32,
    surface_width: u32,
    suggestions: &[String],
    selected: Option<usize>,
) {
    let Some(panel) = suggestion_panel_rect(band, surface_width, suggestions.len()) else {
        return;
    };
    let scale = OMNIBOX_TEXT_SCALE;
    let text_height = crate::band_font::GLYPH_HEIGHT * scale;
    let text_y_offset = SUGGESTION_ROW_HEIGHT.saturating_sub(text_height) / 2;
    for (index, url) in suggestions.iter().enumerate() {
        let row = suggestion_row_rect(panel, index);
        let fill = if selected == Some(index) {
            suggestion_row_selected_color()
        } else {
            suggestion_row_color()
        };
        fb.fill_rect(row, fill);
        let text_x = (row.x + OMNIBOX_PAD_X as i32) as u32;
        let clip_right = (row.x + row.width as i32 - OMNIBOX_PAD_X as i32) as u32;
        if clip_right <= text_x {
            continue;
        }
        let text_y = (row.y + text_y_offset as i32) as u32;
        crate::band_font::blit_text(
            fb,
            text_x,
            text_y,
            url,
            omnibox_text_color(),
            scale,
            clip_right,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_carry_the_recorded_band_geometry() {
        // The D156 design values: the 28 px tab-strip-scale band + the
        // neutral light toolbar gray (the D161 theme's Light default).
        assert_eq!(BAND_HEIGHT_PX, 28, "the band height is the design value");
        assert_eq!(
            band_color(Theme::Light),
            Color::new(240, 240, 240, 255),
            "the light band color is the design value"
        );
        assert_eq!(
            band_rect(640, 28),
            Rect::new(0, 0, 640, 28),
            "the band rect spans the window's top rows"
        );
    }

    #[test]
    fn should_decode_the_theme_vocabulary_case_insensitively() {
        // The D161 theme vocabulary: the settings store's opaque theme
        // value decodes ASCII case-insensitively (the D160 posture — the
        // typed consumers decode at their wiring); surrounding
        // whitespace never rides meaningful.
        assert_eq!(Theme::parse("light"), Some(Theme::Light));
        assert_eq!(Theme::parse("dark"), Some(Theme::Dark));
        assert_eq!(Theme::parse("DARK"), Some(Theme::Dark));
        assert_eq!(Theme::parse("  Light  "), Some(Theme::Light));
        assert_eq!(Theme::parse("sepia"), None, "an unknown theme fails closed");
        assert_eq!(Theme::parse(""), None, "the empty value fails closed");
    }

    #[test]
    fn should_carry_the_themed_control_colors() {
        // The D161 design values: the dark theme lightens the nav
        // arrows so they stay readable over the dark band (the enabled
        // arrow recedes to a light gray, the disabled recedes further);
        // the light theme keeps the D157 palette.
        assert_eq!(
            nav_arrow_enabled(Theme::Light),
            Color::new(60, 60, 60, 255),
            "the light enabled arrow"
        );
        assert_eq!(
            nav_arrow_enabled(Theme::Dark),
            Color::new(200, 200, 200, 255),
            "the dark enabled arrow"
        );
        assert_eq!(
            nav_arrow_disabled(Theme::Light),
            Color::new(190, 190, 190, 255),
            "the light disabled arrow"
        );
        assert_eq!(
            nav_arrow_disabled(Theme::Dark),
            Color::new(110, 110, 110, 255),
            "the dark disabled arrow"
        );
        assert_eq!(
            band_color(Theme::Dark),
            Color::new(40, 40, 40, 255),
            "the dark band color"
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
        paint_band(&mut fb, 640, 28, Theme::Light);
        let band = band_color(Theme::Light);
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
    fn should_paint_the_band_rows_with_the_dark_theme_color() {
        // The D161 theme consumer: the dark theme paints the band with
        // the dark toolbar gray (the settings store's theme value rides
        // the window layer's read; the band paints it).
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, 28, Theme::Dark);
        let band = band_color(Theme::Dark);
        assert_eq!(fb.pixel(0, 0), Some(band), "the dark band's top-left row");
        assert_eq!(fb.pixel(320, 27), Some(band), "the dark band's last row");
    }

    #[test]
    fn should_keep_the_band_0_geometry_as_a_no_op() {
        // The band-0 shape is the pre-chrome geometry exactly — the test
        // helpers and the headless paths ride it.
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, 0, Theme::Light);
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
        // The surface width rides the omnibox rect (leg 150, D158); the
        // nav points below resolve onto the nav buttons regardless.
        assert_eq!(
            band_target_at(10.0, 10.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Back),
            "the back button's rect"
        );
        assert_eq!(
            band_target_at(35.0, 10.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Forward),
            "the forward button's rect"
        );
        // The edges ride the half-open shape.
        assert_eq!(
            band_target_at(4.0, 4.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Back),
            "the back button's top-left edge"
        );
        assert_eq!(
            band_target_at(28.0, 10.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Forward),
            "the forward button's left edge"
        );
        assert_eq!(
            band_target_at(24.0, 10.0, BAND_HEIGHT_PX, 640),
            None,
            "the back button's right edge is the gap"
        );
        // The gap + the margins + below the band resolve to nothing.
        assert_eq!(
            band_target_at(26.0, 10.0, BAND_HEIGHT_PX, 640),
            None,
            "the gap between the buttons"
        );
        assert_eq!(
            band_target_at(2.0, 10.0, BAND_HEIGHT_PX, 640),
            None,
            "the left margin"
        );
        assert_eq!(
            band_target_at(100.0, 30.0, BAND_HEIGHT_PX, 640),
            None,
            "below the band"
        );
        // A zero band carries no controls (the injection-seam posture).
        assert_eq!(
            band_target_at(10.0, 10.0, 0, 640),
            None,
            "a zero band is inert"
        );
    }

    #[test]
    fn should_carry_the_recorded_omnibox_geometry() {
        // The D158 design values: the box stretches from x 52 (the nav
        // controls' right edge + the gap) to the right margin, riding the
        // band's vertical center at 18 px.
        assert_eq!(OMNIBOX_LEFT, 52, "the omnibox's left edge");
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 640),
            Some(Rect::new(52, 5, 584, 18)),
            "the stretch rect over a 640 px window"
        );
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 56),
            None,
            "a window exactly the left edge + the margin is degenerate"
        );
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 57),
            Some(Rect::new(52, 5, 1, 18)),
            "the one-px-wide box rides"
        );
        assert_eq!(omnibox_rect(0, 640), None, "a zero band is inert");
    }

    #[test]
    fn should_resolve_omnibox_hits_and_keep_the_margins_inert() {
        // The box rides (52, 5, 584, 18) — half-open; the right margin
        // ([636, 640)) + the rows above/below the box stay inert, and the
        // nav buttons keep their rects (the omnibox never eats them).
        assert_eq!(
            band_target_at(100.0, 14.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Omnibox),
            "the box's interior"
        );
        assert_eq!(
            band_target_at(52.0, 5.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Omnibox),
            "the box's top-left edge"
        );
        assert_eq!(
            band_target_at(635.0, 14.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Omnibox),
            "the last in-box column"
        );
        assert_eq!(
            band_target_at(636.0, 14.0, BAND_HEIGHT_PX, 640),
            None,
            "the right margin is inert"
        );
        assert_eq!(
            band_target_at(100.0, 4.0, BAND_HEIGHT_PX, 640),
            None,
            "the row above the box is inert"
        );
        assert_eq!(
            band_target_at(100.0, 23.0, BAND_HEIGHT_PX, 640),
            None,
            "the row below the box is inert"
        );
        assert_eq!(
            band_target_at(100.0, 22.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Omnibox),
            "the last in-box row"
        );
        // The nav buttons keep their hits (the omnibox never wins there).
        assert_eq!(
            band_target_at(10.0, 10.0, BAND_HEIGHT_PX, 640),
            Some(ChromeTarget::Back),
            "the back button keeps its rect"
        );
        // A too-narrow window carries no omnibox hit (the degenerate
        // shape — the nav controls keep theirs).
        assert_eq!(
            band_target_at(100.0, 14.0, BAND_HEIGHT_PX, 50),
            None,
            "a too-narrow window carries no omnibox"
        );
    }

    #[test]
    fn should_paint_the_nav_arrows_with_the_enabled_and_disabled_colors() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        // Back enabled (dark), forward disabled (light).
        paint_nav_controls(&mut fb, BAND_HEIGHT_PX, true, false, Theme::Light);
        // The back arrow's wide center row (row 6 — the scanline's widest)
        // carries the enabled color; the forward arrow's carries the
        // disabled color.
        assert_eq!(
            fb.pixel(14, 14),
            Some(nav_arrow_enabled(Theme::Light)),
            "the enabled back arrow"
        );
        assert_eq!(
            fb.pixel(38, 14),
            Some(nav_arrow_disabled(Theme::Light)),
            "the disabled forward arrow"
        );
        // The tip row (row 0 — 1 px wide at the right edge for the back
        // arrow) rides the enabled color too.
        assert_eq!(
            fb.pixel(19, 8),
            Some(nav_arrow_enabled(Theme::Light)),
            "the back arrow's tip row"
        );
        // The gap between the buttons keeps the band color.
        assert_eq!(
            fb.pixel(26, 14),
            Some(band_color(Theme::Light)),
            "the gap rides the band"
        );
        // The disabled arrow stays visible (the light color differs from
        // the enabled dark).
        assert_ne!(
            nav_arrow_enabled(Theme::Light),
            nav_arrow_disabled(Theme::Light),
            "the enabled/disabled colors differ"
        );
    }

    #[test]
    fn should_paint_the_nav_arrows_in_the_dark_theme_colors() {
        // The D161 theme consumer: the dark band paints the arrows in
        // the dark-theme colors (the enabled arrow lightens so it stays
        // readable over the dark band).
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Dark);
        paint_nav_controls(&mut fb, BAND_HEIGHT_PX, true, false, Theme::Dark);
        assert_eq!(
            fb.pixel(14, 14),
            Some(nav_arrow_enabled(Theme::Dark)),
            "the enabled back arrow rides the dark enabled color"
        );
        assert_eq!(
            fb.pixel(38, 14),
            Some(nav_arrow_disabled(Theme::Dark)),
            "the disabled forward arrow rides the dark disabled color"
        );
        assert_eq!(
            fb.pixel(26, 14),
            Some(band_color(Theme::Dark)),
            "the gap rides the dark band"
        );
    }

    #[test]
    fn should_keep_the_band_0_nav_controls_as_a_no_op() {
        // The band-0 shape (the test helpers + the headless-windowed
        // state) paints no controls — the injection-seam posture extends.
        let mut fb = Framebuffer::new(640, 360);
        paint_nav_controls(&mut fb, 0, true, true, Theme::Light);
        assert_eq!(
            fb.pixel(14, 14),
            Some(Color::TRANSPARENT),
            "a zero band paints no controls"
        );
    }

    // --- The omnibox (leg 150, D158) -----------------------------------------
    //
    // The band's second consumer: the address-bar input surface. The box
    // stretches across the band; the text rides the band's pixel-art glyph
    // surface; the caret rides the focus state. The window layer owns the
    // text buffer + the focus state (the paint is pure).

    #[test]
    fn should_paint_the_omnibox_box_with_the_url_text() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, "http://a.test/", false);
        // The border rides the box's edges.
        assert_eq!(
            fb.pixel(52, 5),
            Some(omnibox_border()),
            "the top-left corner"
        );
        assert_eq!(fb.pixel(300, 5), Some(omnibox_border()), "the top edge");
        assert_eq!(fb.pixel(52, 14), Some(omnibox_border()), "the left edge");
        assert_eq!(fb.pixel(635, 14), Some(omnibox_border()), "the right edge");
        // The fill rides the box's interior (the text is short — the
        // right side stays fill).
        assert_eq!(fb.pixel(630, 14), Some(omnibox_fill()), "the interior fill");
        // The band rides outside the box.
        assert_eq!(
            fb.pixel(50, 14),
            Some(band_color(Theme::Light)),
            "left of the box"
        );
        assert_eq!(
            fb.pixel(638, 14),
            Some(band_color(Theme::Light)),
            "right of the box"
        );
        // The text rides the glyph surface: 'h' (the first char) at the
        // text pen — the glyph's top row is #.. (the left column).
        assert_eq!(
            fb.pixel(56, 9),
            Some(omnibox_text_color()),
            "the first glyph's top-left pixel"
        );
        // No caret when unfocused: the pen after the last glyph ('/' —
        // 14 chars in; the caret would ride at 166) stays fill.
        assert_eq!(
            fb.pixel(166, 9),
            Some(omnibox_fill()),
            "the unfocused box carries no caret"
        );
    }

    #[test]
    fn should_paint_the_caret_only_when_focused() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, "http://a.test/", true);
        // The caret rides one grid px (2 px at scale 2) after the last
        // glyph's ink: 14 chars — the rect is
        // (text_x + 14*8 - 2, 9, 2, 10) = (166, 9, 2, 10).
        assert_eq!(
            fb.pixel(166, 9),
            Some(omnibox_text_color()),
            "the caret's left column"
        );
        assert_eq!(
            fb.pixel(167, 9),
            Some(omnibox_text_color()),
            "the caret's right column"
        );
        assert_eq!(
            fb.pixel(166, 18),
            Some(omnibox_text_color()),
            "the caret rides the text height"
        );
    }

    #[test]
    fn should_scroll_the_text_to_keep_the_caret_visible() {
        // The tail view (the D158 design decision): the text overflows
        // the box (120 chars × 8 px > the 575 px inner width — 71 glyphs
        // fit), so the leading 49 glyphs scroll out; the first visible
        // glyph is text[49] = '9' and the caret clamps inside the clip.
        let text = "0123456789".repeat(12);
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, &text, true);
        // '9' row 0 is .#. (the center column) — the text pen's left
        // column stays fill while the center rides the ink.
        assert_eq!(
            fb.pixel(56, 9),
            Some(omnibox_fill()),
            "the scrolled-out glyph leaves the pen's left column blank"
        );
        assert_eq!(
            fb.pixel(58, 9),
            Some(omnibox_text_color()),
            "the first visible glyph ('9') rides the pen"
        );
        // No ink past the clip: the padding column right of the clip
        // stays fill.
        assert_eq!(
            fb.pixel(633, 9),
            Some(omnibox_fill()),
            "the clip cuts the text at the inner edge"
        );
        // The caret clamps inside the clip: 71 glyphs × 8 px − the 2 px
        // gap = the caret at x 622 (the text end is past the clip).
        assert_eq!(
            fb.pixel(622, 9),
            Some(omnibox_text_color()),
            "the caret rides after the last visible glyph"
        );
        assert_eq!(
            fb.pixel(623, 9),
            Some(omnibox_text_color()),
            "the caret's right column"
        );
    }

    #[test]
    fn should_keep_the_band_0_omnibox_as_a_no_op() {
        // The band-0 shape (the test helpers + the headless-windowed
        // state) paints no omnibox — the injection-seam posture extends.
        let mut fb = Framebuffer::new(640, 360);
        paint_omnibox(&mut fb, 0, 640, "http://a.test/", true);
        assert_eq!(
            fb.pixel(300, 14),
            Some(Color::TRANSPARENT),
            "a zero band paints no omnibox"
        );
    }

    // --- The omnibox suggestions (leg 151, D159) ------------------------------
    //
    // The C4 second half ("visited state feeds omnibox suggestions"): the
    // panel rides below the band while the omnibox is focused — the rows
    // tile the panel exactly (the hit + the draw share the rects), the
    // text rides the band's pixel-art glyph surface (the D158 ride).

    #[test]
    fn should_carry_the_recorded_suggestion_geometry() {
        // The D159 design values: the 16 px row + the 8-row cap; the
        // panel rides the omnibox's x/width starting at the band's
        // bottom edge.
        assert_eq!(
            SUGGESTION_ROW_HEIGHT, 16,
            "the row height is the design value"
        );
        assert_eq!(SUGGESTION_MAX_ROWS, 8, "the row cap is the design value");
        assert_eq!(
            suggestion_panel_rect(BAND_HEIGHT_PX, 640, 2),
            Some(Rect::new(52, 28, 584, 32)),
            "the panel rect under the band"
        );
        assert_eq!(
            suggestion_panel_rect(BAND_HEIGHT_PX, 640, 0),
            None,
            "zero rows carry no panel"
        );
        assert_eq!(
            suggestion_panel_rect(0, 640, 2),
            None,
            "a zero band is inert"
        );
        assert_eq!(
            suggestion_panel_rect(BAND_HEIGHT_PX, 50, 2),
            None,
            "a too-narrow window carries no panel"
        );
        let panel = suggestion_panel_rect(BAND_HEIGHT_PX, 640, 2).expect("the panel rides");
        assert_eq!(
            suggestion_row_rect(panel, 0),
            Rect::new(52, 28, 584, 16),
            "the first row tiles the panel"
        );
        assert_eq!(
            suggestion_row_rect(panel, 1),
            Rect::new(52, 44, 584, 16),
            "the second row tiles the panel"
        );
    }

    #[test]
    fn should_cap_the_suggestion_capacity_by_the_page_region() {
        // 360 - 28 = 332 page rows → 20 rows fit → the cap rides 8.
        assert_eq!(
            suggestion_capacity(360, BAND_HEIGHT_PX),
            8,
            "the row cap rides"
        );
        // 60 - 28 = 32 page rows → exactly 2 rows fit.
        assert_eq!(
            suggestion_capacity(60, BAND_HEIGHT_PX),
            2,
            "the short page region caps the rows"
        );
        // The degenerate shape (no page extent) carries no capacity.
        assert_eq!(
            suggestion_capacity(28, BAND_HEIGHT_PX),
            0,
            "the degenerate surface carries no rows"
        );
        assert_eq!(
            suggestion_capacity(360, 0),
            8,
            "a zero band leaves the full surface"
        );
    }

    #[test]
    fn should_resolve_suggestion_row_hits() {
        // Two rows tile y 28..44 and 44..60 (half-open); the band rows
        // above + the margins + the rows below resolve to nothing.
        assert_eq!(
            suggestion_target_at(300.0, 30.0, BAND_HEIGHT_PX, 640, 2),
            Some(0),
            "the first row's interior"
        );
        assert_eq!(
            suggestion_target_at(300.0, 44.0, BAND_HEIGHT_PX, 640, 2),
            Some(1),
            "the row seam rides the second row"
        );
        assert_eq!(
            suggestion_target_at(300.0, 59.0, BAND_HEIGHT_PX, 640, 2),
            Some(1),
            "the second row's last row"
        );
        assert_eq!(
            suggestion_target_at(300.0, 60.0, BAND_HEIGHT_PX, 640, 2),
            None,
            "below the panel"
        );
        assert_eq!(
            suggestion_target_at(300.0, 27.0, BAND_HEIGHT_PX, 640, 2),
            None,
            "above the panel (the band)"
        );
        assert_eq!(
            suggestion_target_at(51.0, 30.0, BAND_HEIGHT_PX, 640, 2),
            None,
            "left of the panel"
        );
        assert_eq!(
            suggestion_target_at(636.0, 30.0, BAND_HEIGHT_PX, 640, 2),
            None,
            "right of the panel"
        );
        assert_eq!(
            suggestion_target_at(300.0, 30.0, 0, 640, 2),
            None,
            "a zero band is inert"
        );
        assert_eq!(
            suggestion_target_at(300.0, 30.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "zero rows resolve to nothing"
        );
    }

    #[test]
    fn should_paint_the_suggestion_rows_with_the_selection() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        let rows = vec!["http://a.test/".to_string(), "http://b.test/".to_string()];
        paint_suggestions(&mut fb, BAND_HEIGHT_PX, 640, &rows, Some(1));
        // The unselected row rides the plain fill; the selected row the
        // highlight.
        assert_eq!(
            fb.pixel(300, 30),
            Some(suggestion_row_color()),
            "the unselected row's fill"
        );
        assert_eq!(
            fb.pixel(300, 50),
            Some(suggestion_row_selected_color()),
            "the selected row's highlight"
        );
        // The text ink rides the pen: row 0's 'h' (the left stem, the
        // top row) at (56, 31); the selected row's 'h' at (56, 47).
        assert_eq!(
            fb.pixel(56, 31),
            Some(omnibox_text_color()),
            "the first row's glyph"
        );
        assert_eq!(
            fb.pixel(56, 47),
            Some(omnibox_text_color()),
            "the selected row's glyph"
        );
        // The band rides above the panel; the rows below stay untouched.
        assert_eq!(
            fb.pixel(300, 27),
            Some(band_color(Theme::Light)),
            "the band rides above the panel"
        );
        assert_eq!(
            fb.pixel(300, 60),
            Some(Color::TRANSPARENT),
            "the rows below the panel are untouched"
        );
        assert_ne!(
            suggestion_row_color(),
            suggestion_row_selected_color(),
            "the highlight differs from the plain fill"
        );
    }

    #[test]
    fn should_keep_the_band_0_suggestion_panel_as_a_no_op() {
        // The band-0 shape (the test helpers + the headless-windowed
        // state) paints no panel — the injection-seam posture extends;
        // an empty list paints nothing either.
        let mut fb = Framebuffer::new(640, 360);
        paint_suggestions(&mut fb, 0, 640, &["http://a.test/".to_string()], None);
        assert_eq!(
            fb.pixel(300, 28),
            Some(Color::TRANSPARENT),
            "a zero band paints no panel"
        );
        paint_suggestions(&mut fb, BAND_HEIGHT_PX, 640, &[], None);
        assert_eq!(
            fb.pixel(300, 28),
            Some(Color::TRANSPARENT),
            "an empty list paints no panel"
        );
    }
}
