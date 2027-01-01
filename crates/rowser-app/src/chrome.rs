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
//! the omnibox (D158), the suggestion panel (D159), the theme
//! colors (D161 — [`Theme`] + the themed band/arrow paints), the tab
//! strip (D162 — features.md C1's core: the tabs + the new-tab
//! button ride the band's right edge; the omnibox shrinks to the
//! strip's left edge), and the context menu (D164 — features.md
//! C12's v0 shape: the right button's menu rides over the page
//! region; the panel clamps inside the surface below the band). The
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
    /// A tab strip body (leg 154, D162 — features.md C1's core): the
    /// click switches the window onto the tab's frozen document state
    /// (the D162 freeze/thaw shape). The index rides the strip's
    /// left-to-right order.
    Tab(usize),
    /// The new-tab button (leg 154, D162): the click opens a fresh tab
    /// (the default-page posture — the D162 design decision).
    NewTab,
    /// A tab's close zone (leg 154, D162): the click closes the tab
    /// (the right-edge sub-rect — the browser shape's close affordance).
    CloseTab(usize),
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
        // The omnibox rides its own stretch rect (omnibox_rect) and the
        // tab strip rides its own rects (tab_rects / new_tab_rect) — the
        // nav-button iteration in band_target_at never passes them here;
        // the arms keep the match exhaustive without a panic path.
        ChromeTarget::Omnibox
        | ChromeTarget::Tab(_)
        | ChromeTarget::NewTab
        | ChromeTarget::CloseTab(_) => NAV_MARGIN,
    };
    let y = band.saturating_sub(NAV_BUTTON_SIZE) / 2;
    Rect::new(x as i32, y as i32, NAV_BUTTON_SIZE, NAV_BUTTON_SIZE)
}

/// Resolves a window point inside the band onto a chrome control (leg
/// 149, D157; the omnibox variant rides leg 150, D158; the tab strip
/// variant rides leg 154, D162): `None` outside the band's controls
/// (the gap, the margins, and the rows below the controls — the
/// document mapping rides those) or on a zero band (the
/// injection-seam posture). `tab_count` carries the window's tab count
/// (the strip geometry + the omnibox shrink — zero tabs ride the
/// pre-strip shape exactly). The rects are half-open
/// (`[x0, x1) × [y0, y1)`).
#[must_use]
pub(crate) fn band_target_at(
    win_x: f64,
    win_y: f64,
    band: u32,
    surface_width: u32,
    tab_count: usize,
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
    // The tab strip (leg 154, D162): the tab bodies + the close zones
    // ride the strip rects; the close zone is the tab's right-edge
    // sub-rect (the browser shape's close affordance).
    if let Some(rects) = tab_rects(band, surface_width, tab_count) {
        for (index, rect) in rects.iter().enumerate() {
            if win_x >= rect.x as f64
                && win_x < (rect.x + rect.width as i32) as f64
                && win_y >= rect.y as f64
                && win_y < (rect.y + rect.height as i32) as f64
            {
                let close_left = (rect.x + rect.width as i32) as f64 - TAB_CLOSE_ZONE as f64;
                return Some(if win_x >= close_left {
                    ChromeTarget::CloseTab(index)
                } else {
                    ChromeTarget::Tab(index)
                });
            }
        }
    }
    // The new-tab button (leg 154, D162): the button's whole rect rides
    // the hit (the nav button's forgiving shape). The button rides the
    // strip — zero tabs carry no strip and no button (the pre-strip
    // shape keeps the omnibox's full stretch).
    if tab_count > 0
        && let Some(rect) = new_tab_rect(band, surface_width)
        && win_x >= rect.x as f64
        && win_x < (rect.x + rect.width as i32) as f64
        && win_y >= rect.y as f64
        && win_y < (rect.y + rect.height as i32) as f64
    {
        return Some(ChromeTarget::NewTab);
    }
    // The omnibox (leg 150, D158): the stretched address-bar rect — the
    // click focuses the band's text input over the window layer. The
    // box shrinks to the tab strip's left edge when the strip fits
    // (the D162 shape).
    if let Some(rect) = omnibox_rect(band, surface_width, tab_count)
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
/// margin, riding the band's vertical center. `tab_count` carries the
/// window's tab count (leg 154, D162): when the strip fits, the box
/// stops at the strip's left edge - the gap (the browser shape — the
/// address bar yields the band's right edge to the tabs); an
/// overflowing strip (the tabs would start left of the window) keeps
/// the full stretch (the degenerate shape — the tabs fail closed, the
/// box never vanishes). `None` on a zero band or when the window is
/// too narrow to carry the box (the degenerate shape — the narrow
/// window's band keeps the nav controls only).
#[must_use]
pub(crate) fn omnibox_rect(band: u32, surface_width: u32, tab_count: usize) -> Option<Rect> {
    if band == 0 {
        return None;
    }
    let right_edge = match tab_rects(band, surface_width, tab_count) {
        Some(rects) => (rects[0].x - TAB_GAP as i32).max(0) as u32,
        None => surface_width.saturating_sub(OMNIBOX_RIGHT_MARGIN),
    };
    let width = right_edge.saturating_sub(OMNIBOX_LEFT);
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
    tab_count: usize,
) {
    let Some(rect) = omnibox_rect(band, surface_width, tab_count) else {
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
pub(crate) fn suggestion_panel_rect(
    band: u32,
    surface_width: u32,
    rows: usize,
    tab_count: usize,
) -> Option<Rect> {
    if rows == 0 {
        return None;
    }
    let omnibox = omnibox_rect(band, surface_width, tab_count)?;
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
    tab_count: usize,
) -> Option<usize> {
    let panel = suggestion_panel_rect(band, surface_width, rows, tab_count)?;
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
    tab_count: usize,
) {
    let Some(panel) = suggestion_panel_rect(band, surface_width, suggestions.len(), tab_count)
    else {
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

// --- The tab strip (leg 154, D162) -------------------------------------------
//
// The band's third consumer line: the tab strip (features.md C1's core —
// new, close, switch + the active/inactive state). The strip rides the
// band's right edge: the tabs tile left-to-right against the new-tab
// button (the right margin), the omnibox shrinks to the strip's left
// edge. The close zone is the tab's right-edge sub-rect (the browser
// shape's close affordance); the labels ride the band's pixel-art glyph
// surface (the D158 ride — the truncation keeps them inside the tab).
// This module stays pure geometry + paint; the window layer owns the tab
// model + the switch/close/new actions.

/// The tab body's width in px (the D162 design value — the strip tiles
/// fixed-width tabs; the label truncates to the tab's inner width).
pub(crate) const TAB_WIDTH: u32 = 160;
/// The gap between two tabs (and between the last tab and the new-tab
/// button) in px (the D162 design value).
pub(crate) const TAB_GAP: u32 = 2;
/// The new-tab button's size in px (the D162 design value — the nav
/// button's sibling; the square rides the band's vertical center).
pub(crate) const NEW_TAB_BUTTON_SIZE: u32 = 20;
/// The close zone's width in px (the D162 design value — the tab's
/// right-edge sub-rect; the hit + the glyph ride it).
pub(crate) const TAB_CLOSE_ZONE: u32 = 16;
/// The label's paint scale (the D162 design value — the scale-2 glyph
/// surface, the omnibox sibling).
pub(crate) const TAB_TEXT_SCALE: u32 = 2;
/// The label's inner padding on the tab's left edge (the D162 design
/// value — the label + the close zone inset from the tab's borders).
pub(crate) const TAB_PAD_X: u32 = 4;

/// The active tab's fill color (the D162 design value — white; the
/// omnibox fill's sibling: the active tab reads as the raised surface).
#[must_use]
pub(crate) fn tab_fill_active() -> Color {
    Color::new(255, 255, 255, 255)
}

/// The inactive tab's fill color (the D162 design value — the receding
/// toolbar gray; the inactive tab stays visible but recedes, the nav
/// arrow's disabled posture's sibling).
#[must_use]
pub(crate) fn tab_fill_inactive() -> Color {
    Color::new(222, 222, 222, 255)
}

/// The new-tab button's rect: the right margin's square riding the
/// band's vertical center (the nav button's shape at the band's right
/// edge). `None` on a zero band or a surface too narrow to carry the
/// margin + the button (the degenerate shape).
#[must_use]
pub(crate) fn new_tab_rect(band: u32, surface_width: u32) -> Option<Rect> {
    if band == 0 {
        return None;
    }
    let right = surface_width.checked_sub(NAV_MARGIN)?;
    let x = right.checked_sub(NEW_TAB_BUTTON_SIZE)?;
    let y = band.saturating_sub(NEW_TAB_BUTTON_SIZE) / 2;
    Some(Rect::new(
        x as i32,
        y as i32,
        NEW_TAB_BUTTON_SIZE,
        NEW_TAB_BUTTON_SIZE,
    ))
}

/// The tab bodies' rects: `tab_count` tabs tiling left-to-right against
/// the new-tab button's left edge (the last tab stops at the button's
/// left edge - the gap; each tab rides the full band height). `None` on
/// a zero band, zero tabs, or an overflowing strip (the tabs would
/// start left of the window — the degenerate shape fail-closes; the
/// omnibox keeps its full stretch).
#[must_use]
pub(crate) fn tab_rects(band: u32, surface_width: u32, tab_count: usize) -> Option<Vec<Rect>> {
    if band == 0 || tab_count == 0 {
        return None;
    }
    let button = new_tab_rect(band, surface_width)?;
    let stride = (TAB_WIDTH + TAB_GAP) as i64;
    let first_x = button.x as i64 - tab_count as i64 * stride;
    if first_x < 0 {
        // The overflow shape (the D162 degenerate class).
        return None;
    }
    let first_x = first_x as i32;
    Some(
        (0..tab_count)
            .map(|index| Rect::new(first_x + index as i32 * stride as i32, 0, TAB_WIDTH, band))
            .collect(),
    )
}

/// Fits `text` to `inner_width` px at `scale`: the glyphs that fit ride
/// whole; a longer label truncates with the ASCII ellipsis (`...` — the
/// band font carries no unicode one); a sub-ellipsis budget truncates
/// plain (the no-ellipsis shape).
#[must_use]
pub(crate) fn fit_label(text: &str, inner_width: u32, scale: u32) -> String {
    let advance = crate::band_font::advance(scale);
    let budget = inner_width.checked_div(advance).unwrap_or(0) as usize;
    if text.chars().count() <= budget {
        return text.to_owned();
    }
    if budget >= 3 {
        let mut fitted: String = text.chars().take(budget - 3).collect();
        fitted.push_str("...");
        fitted
    } else {
        text.chars().take(budget).collect()
    }
}

/// Paints the tab strip over the presented framebuffer (leg 154,
/// D162): the tab bodies ride the active/inactive fills, the labels the
/// band's pixel-art glyph surface (the D158 ride — truncated to the
/// tab's inner width), the close zone the `x` glyph, and the new-tab
/// button the `+` glyph. A zero band, an empty label list, or an
/// overflowing strip is a no-op (the injection-seam posture extends).
pub(crate) fn paint_tab_strip(
    fb: &mut Framebuffer,
    band: u32,
    surface_width: u32,
    labels: &[String],
    active: usize,
) {
    if band == 0 || labels.is_empty() {
        return;
    }
    let Some(rects) = tab_rects(band, surface_width, labels.len()) else {
        return;
    };
    let scale = TAB_TEXT_SCALE;
    let glyph_height = crate::band_font::GLYPH_HEIGHT * scale;
    let text_y = band.saturating_sub(glyph_height) / 2;
    let advance = crate::band_font::advance(scale);
    for (index, rect) in rects.iter().enumerate() {
        let fill = if index == active {
            tab_fill_active()
        } else {
            tab_fill_inactive()
        };
        fb.fill_rect(*rect, fill);
        // The label: inset from the tab's left edge, clipped before the
        // close zone (the truncation keeps it inside the tab).
        let close_left = rect.x + rect.width as i32 - TAB_CLOSE_ZONE as i32;
        let text_x = (rect.x + TAB_PAD_X as i32).max(rect.x) as u32;
        let clip_right = (close_left - 2).max(text_x as i32) as u32;
        if clip_right > text_x {
            let inner = clip_right - text_x;
            let label = fit_label(&labels[index], inner, scale);
            crate::band_font::blit_text(
                fb,
                text_x,
                text_y,
                &label,
                omnibox_text_color(),
                scale,
                clip_right,
            );
        }
        // The close glyph: the `x` centered in the close zone.
        let close_x =
            (close_left + (TAB_CLOSE_ZONE as i32 - advance as i32) / 2).max(close_left) as u32;
        crate::band_font::blit_text(
            fb,
            close_x,
            text_y,
            "x",
            omnibox_text_color(),
            scale,
            (rect.x + rect.width as i32).max(0) as u32,
        );
    }
    // The new-tab button: the `+` glyph centered in the button rect.
    if let Some(button) = new_tab_rect(band, surface_width) {
        let glyph_width = crate::band_font::GLYPH_WIDTH * scale;
        let x = (button.x + (button.width as i32 - glyph_width as i32) / 2).max(button.x) as u32;
        let y = (button.y + (button.height as i32 - glyph_height as i32) / 2).max(button.y) as u32;
        crate::band_font::blit_text(
            fb,
            x,
            y,
            "+",
            omnibox_text_color(),
            scale,
            (button.x + button.width as i32).max(0) as u32,
        );
    }
}

// --- The context menu (leg 156, D164) ------------------------------------------
//
// The band's last consumer (features.md C12's v0 shape): the right
// button's menu rides over the page region. The panel clamps inside the
// surface below the band (the menu never leaves the window and never
// covers the band — the page region too short anchors the panel at the
// band's bottom edge and the overflow clips — the D156 posture
// extends); the rows tile the panel exactly (the hit + the draw share
// the rects — the D159 row seam shape); the labels ride the band's
// pixel-art glyph surface (the D158 ride). This module stays pure
// geometry + paint; the window layer owns the item vocabulary (the hit
// target + the session stack) + the action dispatch.

/// The context menu row's height in px (the D164 design value — the
/// D159 suggestion row's sibling: the scale-2 glyph (10 px) + the 3 px
/// top/bottom padding).
pub(crate) const CONTEXT_MENU_ROW_HEIGHT: u32 = 16;
/// The context menu panel's width in px (the D164 design value — the
/// longest v0 label ("Open Link In New Tab", 20 chars × the 8 px
/// scale-2 advance = 160 px) + the 2 × 4 px insets + the slack).
pub(crate) const CONTEXT_MENU_WIDTH: u32 = 176;
/// The context menu label's horizontal inset in px (the D164 design
/// value — the [`OMNIBOX_PAD_X`] sibling).
pub(crate) const CONTEXT_MENU_PAD_X: u32 = 4;
/// The context menu label's text scale (the D164 design value — the
/// [`OMNIBOX_TEXT_SCALE`] sibling).
pub(crate) const CONTEXT_MENU_TEXT_SCALE: u32 = 2;

/// One context menu item's action (leg 156, D164): the vocabulary's
/// dispatch token — the window layer matches it onto the established
/// surfaces (the D157 session body + the D163 background open + the
/// D152 download declaration).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContextMenuAction {
    /// The back session move (the D157 body — delta -1).
    Back,
    /// The reload of the current entry (the D157 body — delta 0: no
    /// cursor move, no visit record).
    Reload,
    /// Opens the link's URL in a new background tab (the D163 shape).
    OpenLinkInNewTab(String),
    /// Downloads the link's URL under the suggested name (the D152
    /// declaration shape — (href, suggested)).
    SaveLink(String, String),
}

/// One context menu row (leg 156, D164): the label + the action token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextMenuItem {
    /// The row's label (the band glyph vocabulary — printable ASCII).
    pub label: String,
    /// The row's dispatch token.
    pub action: ContextMenuAction,
}

/// The open context menu (leg 156, D164): the rows + the panel rect
/// (window coordinates, clamped at the open — the window layer owns the
/// dismissal; the rect rides the surface's geometry at the open).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextMenu {
    /// The rows, top to bottom (the vocabulary's order).
    pub items: Vec<ContextMenuItem>,
    /// The panel's rect (the rows tile it exactly).
    pub rect: Rect,
}

/// The unselected context menu row's fill color (the D164 design value —
/// white; the [`suggestion_row_color`] sibling).
#[must_use]
pub(crate) fn context_menu_row_color() -> Color {
    Color::new(255, 255, 255, 255)
}

/// The context menu panel's rect for `rows` rows anchored at the cursor
/// (leg 156, D164): the panel clamps inside the surface (the menu never
/// leaves the window) and never covers the band (the anchor floor rides
/// the band's bottom edge; a page region shorter than the panel anchors
/// the panel at the band edge and the overflow clips — the [`Rect`]'s
/// paint clips). `None` on zero rows or a surface narrower than the
/// panel (the degenerate guards — the D48 class extends).
#[must_use]
pub(crate) fn context_menu_rect(
    anchor_x: f64,
    anchor_y: f64,
    surface_width: u32,
    surface_height: u32,
    band: u32,
    rows: usize,
) -> Option<Rect> {
    if rows == 0 {
        return None;
    }
    let width = CONTEXT_MENU_WIDTH;
    if surface_width < width {
        return None;
    }
    let rows_u32 = u32::try_from(rows).ok()?;
    let height = rows_u32.checked_mul(CONTEXT_MENU_ROW_HEIGHT)?;
    // The x clamp: the panel shifts inside the surface's right edge.
    let x = anchor_x.min((surface_width - width) as f64).max(0.0) as i32;
    // The y clamp: the anchor floor is the band's bottom edge (the menu
    // never covers the band); the top clamp keeps the panel inside the
    // surface when it fits; a short page region anchors at the floor
    // (the overflow clips).
    let band_floor = band as i32;
    let top = (surface_height as i32) - height as i32;
    let y = anchor_y
        .min(top.max(band_floor) as f64)
        .max(band_floor as f64) as i32;
    Some(Rect::new(x, y, width, height))
}

/// One context menu row's rect over the panel: the rows tile the panel
/// exactly (the hit + the draw share the shape — the [`Rect`] shape
/// rides the panel's rect, not the menu: the window layer passes the
/// stored rect).
fn context_menu_row_rect(rect: &Rect, index: usize) -> Rect {
    let y = rect.y + index as i32 * CONTEXT_MENU_ROW_HEIGHT as i32;
    Rect::new(rect.x, y, rect.width, CONTEXT_MENU_ROW_HEIGHT)
}

/// Resolves a window point inside the context menu panel onto a row
/// index (leg 156, D164): `None` outside the panel. The rows tile the
/// panel exactly — the half-open shape + the fractional-dust fail-closed
/// posture ride the [`suggestion_target_at`] sibling.
#[must_use]
pub(crate) fn context_menu_target_at(rect: &Rect, win_x: f64, win_y: f64) -> Option<usize> {
    if win_x < rect.x as f64
        || win_x >= (rect.x + rect.width as i32) as f64
        || win_y < rect.y as f64
        || win_y >= (rect.y + rect.height as i32) as f64
    {
        return None;
    }
    let rows = (rect.height / CONTEXT_MENU_ROW_HEIGHT).max(1) as usize;
    // The rows tile the panel exactly — the index stays inside; the min
    // keeps the fractional-dust shape fail-closed (the D130 class).
    let index = ((win_y - rect.y as f64) / CONTEXT_MENU_ROW_HEIGHT as f64) as usize;
    Some(index.min(rows - 1))
}

/// Paints the open context menu over the presented framebuffer (leg
/// 156, D164): the rows tile the panel under the white fill, the labels
/// ride the band's pixel-art glyph surface (the D158 ride) clipped to
/// the row's inner width. An empty menu is a no-op (the injection-seam
/// posture extends — the panel rect never rides zero rows).
pub(crate) fn paint_context_menu(fb: &mut Framebuffer, menu: &ContextMenu) {
    if menu.items.is_empty() {
        return;
    }
    let scale = CONTEXT_MENU_TEXT_SCALE;
    let text_height = crate::band_font::GLYPH_HEIGHT * scale;
    let text_y_offset = CONTEXT_MENU_ROW_HEIGHT.saturating_sub(text_height) / 2;
    for (index, item) in menu.items.iter().enumerate() {
        let row = context_menu_row_rect(&menu.rect, index);
        fb.fill_rect(row, context_menu_row_color());
        let text_x = (row.x + CONTEXT_MENU_PAD_X as i32).max(row.x) as u32;
        let clip_right =
            (row.x + row.width as i32 - CONTEXT_MENU_PAD_X as i32).max(text_x as i32) as u32;
        if clip_right <= text_x {
            continue;
        }
        let text_y = (row.y + text_y_offset as i32) as u32;
        crate::band_font::blit_text(
            fb,
            text_x,
            text_y,
            &item.label,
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
            band_target_at(10.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Back),
            "the back button's rect"
        );
        assert_eq!(
            band_target_at(35.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Forward),
            "the forward button's rect"
        );
        // The edges ride the half-open shape.
        assert_eq!(
            band_target_at(4.0, 4.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Back),
            "the back button's top-left edge"
        );
        assert_eq!(
            band_target_at(28.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Forward),
            "the forward button's left edge"
        );
        assert_eq!(
            band_target_at(24.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the back button's right edge is the gap"
        );
        // The gap + the margins + below the band resolve to nothing.
        assert_eq!(
            band_target_at(26.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the gap between the buttons"
        );
        assert_eq!(
            band_target_at(2.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the left margin"
        );
        assert_eq!(
            band_target_at(100.0, 30.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "below the band"
        );
        // A zero band carries no controls (the injection-seam posture).
        assert_eq!(
            band_target_at(10.0, 10.0, 0, 640, 0),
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
            omnibox_rect(BAND_HEIGHT_PX, 640, 0),
            Some(Rect::new(52, 5, 584, 18)),
            "the stretch rect over a 640 px window"
        );
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 56, 0),
            None,
            "a window exactly the left edge + the margin is degenerate"
        );
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 57, 0),
            Some(Rect::new(52, 5, 1, 18)),
            "the one-px-wide box rides"
        );
        assert_eq!(omnibox_rect(0, 640, 0), None, "a zero band is inert");
    }

    #[test]
    fn should_resolve_omnibox_hits_and_keep_the_margins_inert() {
        // The box rides (52, 5, 584, 18) — half-open; the right margin
        // ([636, 640)) + the rows above/below the box stay inert, and the
        // nav buttons keep their rects (the omnibox never eats them).
        assert_eq!(
            band_target_at(100.0, 14.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Omnibox),
            "the box's interior"
        );
        assert_eq!(
            band_target_at(52.0, 5.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Omnibox),
            "the box's top-left edge"
        );
        assert_eq!(
            band_target_at(635.0, 14.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Omnibox),
            "the last in-box column"
        );
        assert_eq!(
            band_target_at(636.0, 14.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the right margin is inert"
        );
        assert_eq!(
            band_target_at(100.0, 4.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the row above the box is inert"
        );
        assert_eq!(
            band_target_at(100.0, 23.0, BAND_HEIGHT_PX, 640, 0),
            None,
            "the row below the box is inert"
        );
        assert_eq!(
            band_target_at(100.0, 22.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Omnibox),
            "the last in-box row"
        );
        // The nav buttons keep their hits (the omnibox never wins there).
        assert_eq!(
            band_target_at(10.0, 10.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Back),
            "the back button keeps its rect"
        );
        // A too-narrow window carries no omnibox hit (the degenerate
        // shape — the nav controls keep theirs).
        assert_eq!(
            band_target_at(100.0, 14.0, BAND_HEIGHT_PX, 50, 0),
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
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, "http://a.test/", false, 0);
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
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, "http://a.test/", true, 0);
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
        paint_omnibox(&mut fb, BAND_HEIGHT_PX, 640, &text, true, 0);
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
        paint_omnibox(&mut fb, 0, 640, "http://a.test/", true, 0);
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
            suggestion_panel_rect(BAND_HEIGHT_PX, 640, 2, 0),
            Some(Rect::new(52, 28, 584, 32)),
            "the panel rect under the band"
        );
        assert_eq!(
            suggestion_panel_rect(BAND_HEIGHT_PX, 640, 0, 0),
            None,
            "zero rows carry no panel"
        );
        assert_eq!(
            suggestion_panel_rect(0, 640, 2, 0),
            None,
            "a zero band is inert"
        );
        assert_eq!(
            suggestion_panel_rect(BAND_HEIGHT_PX, 50, 2, 0),
            None,
            "a too-narrow window carries no panel"
        );
        let panel = suggestion_panel_rect(BAND_HEIGHT_PX, 640, 2, 0).expect("the panel rides");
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
            suggestion_target_at(300.0, 30.0, BAND_HEIGHT_PX, 640, 2, 0),
            Some(0),
            "the first row's interior"
        );
        assert_eq!(
            suggestion_target_at(300.0, 44.0, BAND_HEIGHT_PX, 640, 2, 0),
            Some(1),
            "the row seam rides the second row"
        );
        assert_eq!(
            suggestion_target_at(300.0, 59.0, BAND_HEIGHT_PX, 640, 2, 0),
            Some(1),
            "the second row's last row"
        );
        assert_eq!(
            suggestion_target_at(300.0, 60.0, BAND_HEIGHT_PX, 640, 2, 0),
            None,
            "below the panel"
        );
        assert_eq!(
            suggestion_target_at(300.0, 27.0, BAND_HEIGHT_PX, 640, 2, 0),
            None,
            "above the panel (the band)"
        );
        assert_eq!(
            suggestion_target_at(51.0, 30.0, BAND_HEIGHT_PX, 640, 2, 0),
            None,
            "left of the panel"
        );
        assert_eq!(
            suggestion_target_at(636.0, 30.0, BAND_HEIGHT_PX, 640, 2, 0),
            None,
            "right of the panel"
        );
        assert_eq!(
            suggestion_target_at(300.0, 30.0, 0, 640, 2, 0),
            None,
            "a zero band is inert"
        );
        assert_eq!(
            suggestion_target_at(300.0, 30.0, BAND_HEIGHT_PX, 640, 0, 0),
            None,
            "zero rows resolve to nothing"
        );
    }

    #[test]
    fn should_paint_the_suggestion_rows_with_the_selection() {
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        let rows = vec!["http://a.test/".to_string(), "http://b.test/".to_string()];
        paint_suggestions(&mut fb, BAND_HEIGHT_PX, 640, &rows, Some(1), 0);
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
        paint_suggestions(&mut fb, 0, 640, &["http://a.test/".to_string()], None, 0);
        assert_eq!(
            fb.pixel(300, 28),
            Some(Color::TRANSPARENT),
            "a zero band paints no panel"
        );
        paint_suggestions(&mut fb, BAND_HEIGHT_PX, 640, &[], None, 0);
        assert_eq!(
            fb.pixel(300, 28),
            Some(Color::TRANSPARENT),
            "an empty list paints no panel"
        );
    }

    // --- The tab strip (leg 154, D162) -------------------------------------

    #[test]
    fn should_carry_the_recorded_tab_strip_geometry() {
        // The design values: the 160 px tabs + the 2 px gaps + the
        // 20 px new-tab button (the nav-button sibling); the close zone
        // is the 16 px right-edge sub-rect; the text rides the scale-2
        // glyph surface (the omnibox sibling).
        assert_eq!(TAB_WIDTH, 160, "the tab's width");
        assert_eq!(TAB_GAP, 2, "the inter-tab gap");
        assert_eq!(NEW_TAB_BUTTON_SIZE, 20, "the new-tab button's size");
        assert_eq!(TAB_CLOSE_ZONE, 16, "the close zone's width");
        assert_eq!(TAB_TEXT_SCALE, 2, "the label's paint scale");
        assert_eq!(TAB_PAD_X, 4, "the label's inner padding");
        // The strip's layout rides the rects tiling (the geometry pin's
        // sibling pins the rects + the button against the right margin).
    }

    #[test]
    fn should_place_the_new_tab_button_at_the_right_margin() {
        // The button rides the band's right margin (the nav-button's
        // sibling margin), vertically centered (the 20 px shape).
        assert_eq!(
            new_tab_rect(BAND_HEIGHT_PX, 640),
            Some(Rect::new(616, 4, 20, 20)),
            "the button at the right margin"
        );
        assert_eq!(new_tab_rect(0, 640), None, "a zero band is inert");
        assert_eq!(
            new_tab_rect(BAND_HEIGHT_PX, 20),
            None,
            "a surface too narrow for the margin + the button is inert"
        );
    }

    #[test]
    fn should_tile_the_tab_rects_against_the_new_tab_button() {
        // Two tabs on a 640 px surface: the button rides x 616; the
        // last tab's right edge stops at the button's left edge - the
        // gap (614); tab 0 starts at 616 - 2*162 = 292. The tabs ride
        // the full band height (the strip shape).
        let rects = tab_rects(BAND_HEIGHT_PX, 640, 2).expect("the rects fit");
        assert_eq!(rects.len(), 2, "one rect per tab");
        assert_eq!(rects[0], Rect::new(292, 0, 160, BAND_HEIGHT_PX), "tab 0");
        assert_eq!(rects[1], Rect::new(454, 0, 160, BAND_HEIGHT_PX), "tab 1");
        assert_eq!(
            rects[1].x + rects[1].width as i32,
            614,
            "the last tab stops at the button's left edge - the gap"
        );
        // The degenerate shapes: a zero band, zero tabs, and an
        // overflowing strip (the tabs would start left of the window)
        // all carry no rects.
        assert_eq!(tab_rects(0, 640, 2), None, "a zero band is inert");
        assert_eq!(tab_rects(BAND_HEIGHT_PX, 640, 0), None, "no tabs, no rects");
        assert_eq!(
            tab_rects(BAND_HEIGHT_PX, 300, 2),
            None,
            "an overflowing strip carries no rects"
        );
    }

    #[test]
    fn should_shrink_the_omnibox_to_the_tab_strip() {
        // With two tabs on a 640 px surface the strip starts at 292;
        // the omnibox stops at the strip's left edge - the gap (290).
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 640, 2),
            Some(Rect::new(52, 5, 238, 18)),
            "the box shrinks to the strip"
        );
        // Zero tabs ride the pre-strip stretch (the D158 shape).
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 640, 0),
            Some(Rect::new(52, 5, 584, 18)),
            "zero tabs keep the full stretch"
        );
        // An overflowing strip keeps the full stretch (the degenerate
        // shape — the tabs fail closed, the box never vanishes).
        assert_eq!(
            omnibox_rect(BAND_HEIGHT_PX, 300, 2),
            omnibox_rect(BAND_HEIGHT_PX, 300, 0),
            "an overflowing strip keeps the full stretch"
        );
    }

    #[test]
    fn should_resolve_tab_strip_hits() {
        // Two tabs on a 640 px surface: tab 0 spans [292, 452), tab 1
        // [454, 614); the close zone is the right 16 px of each tab;
        // the new-tab button rides [616, 636).
        assert_eq!(
            band_target_at(300.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::Tab(0)),
            "tab 0's body"
        );
        assert_eq!(
            band_target_at(500.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::Tab(1)),
            "tab 1's body"
        );
        assert_eq!(
            band_target_at(440.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::CloseTab(0)),
            "tab 0's close zone"
        );
        assert_eq!(
            band_target_at(600.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::CloseTab(1)),
            "tab 1's close zone"
        );
        assert_eq!(
            band_target_at(620.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::NewTab),
            "the new-tab button"
        );
        // The inter-tab gap + the strip's left margin stay inert.
        assert_eq!(
            band_target_at(453.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            None,
            "the inter-tab gap"
        );
        // The omnibox shrank: a click past the strip's left edge no
        // longer lands on the box (the strip rides those rows).
        assert_eq!(
            band_target_at(100.0, 14.0, BAND_HEIGHT_PX, 640, 2),
            Some(ChromeTarget::Omnibox),
            "the shrunken box still rides its stretch"
        );
        assert_eq!(
            band_target_at(300.0, 14.0, BAND_HEIGHT_PX, 640, 0),
            Some(ChromeTarget::Omnibox),
            "zero tabs keep the pre-strip omnibox"
        );
        // A zero band carries no tab strip (the injection-seam posture).
        assert_eq!(
            band_target_at(300.0, 14.0, 0, 640, 2),
            None,
            "a zero band is inert"
        );
    }

    #[test]
    fn should_fit_the_label_to_the_inner_width() {
        // The scale-2 advance is 8 px: a 100 px inner width carries 12
        // glyphs. Short labels ride whole; long labels truncate with
        // the ASCII ellipsis (the band font carries no unicode one);
        // a sub-ellipsis budget truncates without it.
        assert_eq!(fit_label("abc", 100, 2), "abc", "the short label rides");
        assert_eq!(
            fit_label("abcdefghijklmno", 100, 2),
            "abcdefghi...",
            "the truncation rides the ellipsis"
        );
        assert_eq!(
            fit_label("abcdefghij", 16, 2),
            "ab",
            "the no-ellipsis budget truncates plain"
        );
        assert_eq!(
            fit_label("abc", 0, 2),
            "",
            "a zero inner width carries nothing"
        );
    }

    #[test]
    fn should_paint_the_tab_strip_with_the_active_highlight() {
        // Two tabs on a 640 px surface, tab 1 active: the active tab
        // rides the white fill (the omnibox sibling), the inactive tab
        // the receding gray; the new-tab button rides the '+' glyph;
        // the band-0 + empty-label shapes are no-ops.
        let mut fb = Framebuffer::new(640, 360);
        paint_band(&mut fb, 640, BAND_HEIGHT_PX, Theme::Light);
        paint_tab_strip(
            &mut fb,
            BAND_HEIGHT_PX,
            640,
            &["http://a.test/".to_string(), "http://b.test/".to_string()],
            1,
        );
        // The inactive tab's body (x 300 — inside tab 0's rect, away
        // from the text) rides the receding gray; the active tab's
        // body (x 470 — inside tab 1) rides the white fill.
        assert_eq!(
            fb.pixel(300, 2),
            Some(tab_fill_inactive()),
            "the inactive tab's fill"
        );
        assert_eq!(
            fb.pixel(470, 2),
            Some(tab_fill_active()),
            "the active tab's fill"
        );
        // The '+' glyph rides the new-tab button's center: over the
        // painted band, the button rect carries non-band pixels (the
        // glyph's ink).
        let button = new_tab_rect(BAND_HEIGHT_PX, 640).expect("the button");
        let mut painted = false;
        for y in button.y..button.y + button.height as i32 {
            for x in button.x..button.x + button.width as i32 {
                if fb.pixel(x, y) != Some(band_color(Theme::Light)) {
                    painted = true;
                }
            }
        }
        assert!(painted, "the new-tab button carries its glyph");
        // The band-0 + empty-label shapes paint nothing.
        let mut zero = Framebuffer::new(640, 360);
        paint_tab_strip(&mut zero, 0, 640, &["a".to_string()], 0);
        assert_eq!(
            zero.pixel(300, 2),
            Some(Color::TRANSPARENT),
            "a zero band paints no strip"
        );
        paint_tab_strip(&mut zero, BAND_HEIGHT_PX, 640, &[], 0);
        assert_eq!(
            zero.pixel(300, 2),
            Some(Color::TRANSPARENT),
            "an empty label list paints no strip"
        );
    }

    // --- The context menu (leg 156, D164) ------------------------------------
    //
    // The band's last consumer (features.md C12's v0 shape): the right
    // button's menu rides over the page region — the panel clamps inside
    // the surface below the band, the rows tile the panel exactly (the
    // hit + the draw share the rects — the D159 row seam shape), and the
    // labels ride the band's pixel-art glyph surface (the D158 ride).
    // This module stays pure geometry + paint; the window layer owns the
    // item vocabulary + the action dispatch.

    #[test]
    fn should_carry_the_recorded_context_menu_geometry() {
        // The D164 design values: the 16 px row (the D159 sibling), the
        // 176 px panel width (the longest v0 label + the insets), the
        // 4 px text inset (the omnibox sibling), the scale-2 text (the
        // omnibox sibling).
        assert_eq!(
            CONTEXT_MENU_ROW_HEIGHT, 16,
            "the row height is the design value"
        );
        assert_eq!(
            CONTEXT_MENU_WIDTH, 176,
            "the panel width is the design value"
        );
        assert_eq!(CONTEXT_MENU_PAD_X, 4, "the text inset is the design value");
        assert_eq!(
            CONTEXT_MENU_TEXT_SCALE, 2,
            "the text scale is the design value"
        );
    }

    #[test]
    fn should_clamp_the_context_menu_panel_inside_the_surface() {
        // The panel shifts inside near the right/bottom edges (the
        // browser shape — the menu never leaves the window); an inside
        // anchor rides as-is.
        assert_eq!(
            context_menu_rect(600.0, 340.0, 640, 360, 0, 2),
            Some(Rect::new(464, 328, 176, 32)),
            "the panel clamps inside the surface"
        );
        assert_eq!(
            context_menu_rect(50.0, 50.0, 640, 360, 0, 2),
            Some(Rect::new(50, 50, 176, 32)),
            "an inside anchor rides as-is"
        );
    }

    #[test]
    fn should_anchor_the_panel_at_the_band_when_the_page_region_is_short() {
        // The panel never covers the band: when the page region is
        // shorter than the panel, the panel anchors at the band's
        // bottom edge and overflows (the fill_rect clip — the D156
        // posture extends).
        assert_eq!(
            context_menu_rect(10.0, 40.0, 640, 50, 28, 2),
            Some(Rect::new(10, 28, 176, 32)),
            "the band floor rides"
        );
    }

    #[test]
    fn should_resolve_none_on_a_too_narrow_surface_or_zero_rows() {
        // The degenerate guards (the D48 class): a surface narrower
        // than the panel carries no rect; zero rows carry no panel.
        assert_eq!(
            context_menu_rect(0.0, 0.0, 100, 360, 0, 2),
            None,
            "a too-narrow surface carries no rect"
        );
        assert_eq!(
            context_menu_rect(0.0, 0.0, 640, 360, 0, 0),
            None,
            "zero rows carry no panel"
        );
    }

    #[test]
    fn should_resolve_the_context_menu_row_half_open() {
        // The rows tile the panel exactly (the D159 row-seam shape —
        // the fractional dust fails closed; the edges are half-open).
        let rect = Rect::new(100, 50, 176, 32);
        assert_eq!(
            context_menu_target_at(&rect, 100.0, 50.0),
            Some(0),
            "the top-left corner rides row 0"
        );
        assert_eq!(
            context_menu_target_at(&rect, 150.0, 65.0),
            Some(0),
            "the row 0 interior"
        );
        assert_eq!(
            context_menu_target_at(&rect, 150.0, 66.0),
            Some(1),
            "row 1 starts at the row 0 end"
        );
        assert_eq!(
            context_menu_target_at(&rect, 150.0, 82.0),
            None,
            "the bottom edge is half-open"
        );
        assert_eq!(
            context_menu_target_at(&rect, 276.0, 60.0),
            None,
            "the right edge is half-open"
        );
        assert_eq!(
            context_menu_target_at(&rect, 150.0, 49.0),
            None,
            "above the panel rides no row"
        );
    }

    #[test]
    fn should_paint_the_context_menu_rows() {
        // The row fills ride the panel, the labels the band glyph
        // surface (the D158 ride), and the outside the panel keeps the
        // background.
        let mut fb = Framebuffer::new(640, 360);
        let background = Color::new(10, 20, 30, 255);
        fb.clear(background);
        let menu = ContextMenu {
            items: vec![
                ContextMenuItem {
                    label: "Back".to_owned(),
                    action: ContextMenuAction::Back,
                },
                ContextMenuItem {
                    label: "Reload".to_owned(),
                    action: ContextMenuAction::Reload,
                },
            ],
            rect: Rect::new(100, 50, 176, 32),
        };
        paint_context_menu(&mut fb, &menu);
        // Row 0's fill (y 50..66): left of the text inset.
        assert_eq!(
            fb.pixel(101, 55),
            Some(context_menu_row_color()),
            "row 0 fills"
        );
        // Row 1's fill (y 66..82).
        assert_eq!(
            fb.pixel(101, 70),
            Some(context_menu_row_color()),
            "row 1 fills"
        );
        // Outside the panel: left + right + above keep the background.
        assert_eq!(
            fb.pixel(50, 55),
            Some(background),
            "left of the panel keeps the background"
        );
        assert_eq!(
            fb.pixel(300, 55),
            Some(background),
            "past the panel's right edge keeps the background"
        );
        assert_eq!(
            fb.pixel(150, 40),
            Some(background),
            "above the panel keeps the background"
        );
        // The label carries ink: the text region differs from the fill.
        let mut inked = false;
        for y in 53..63 {
            for x in 104..160 {
                if fb.pixel(x, y) != Some(context_menu_row_color()) {
                    inked = true;
                }
            }
        }
        assert!(inked, "the label rides the row");
    }

    #[test]
    fn should_paint_nothing_without_items() {
        // The empty menu paints nothing (the no-op shape — the
        // injection-seam posture extends).
        let mut fb = Framebuffer::new(640, 360);
        let background = Color::new(10, 20, 30, 255);
        fb.clear(background);
        let menu = ContextMenu {
            items: Vec::new(),
            rect: Rect::new(100, 50, 176, 0),
        };
        paint_context_menu(&mut fb, &menu);
        assert_eq!(
            fb.pixel(150, 55),
            Some(background),
            "an empty menu paints no rows"
        );
    }
}
