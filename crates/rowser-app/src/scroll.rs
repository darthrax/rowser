//! Pure scroll state and input mapping for the windowed page (leg 18,
//! docs/decisions.md D37). The window layer maps winit keyboard/wheel
//! events onto [`ScrollInput`]; [`ScrollState`] is the deterministic
//! state machine they drive — offset clamping and step semantics live here
//! so they are unit-testable without a display, and the window only wires
//! events to state changes.
//!
//! Sign convention: the offset is the document y coordinate shown at the
//! top of the viewport, so a positive delta moves the viewport *down* the
//! document. A wheel delta is positive when the content should move down
//! (winit's convention), which moves the viewport *up* — the wheel mapping
//! here negates it accordingly.

/// One key step in pixels (arrow keys): v0 uses a fixed step; line-height
/// and text-aware stepping are recorded refinements.
pub(crate) const KEY_STEP_PX: f32 = 40.0;

/// One wheel line in pixels: v0 maps a line delta to the same step as an
/// arrow key; platform-accurate line heights are a recorded refinement.
pub(crate) const WHEEL_LINE_PX: f32 = 40.0;

/// A vertical scroll input, platform-neutral: the window layer maps winit
/// events onto these; the state machine consumes them without knowing winit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollInput {
    /// One step up (arrow up).
    Up,
    /// One step down (arrow down).
    Down,
    /// One viewport up (page up).
    PageUp,
    /// One viewport down (page down).
    PageDown,
    /// Jump to the top of the document (home).
    Home,
    /// Jump to the bottom of the document (end).
    End,
    /// Wheel scroll in lines; positive means the content moves down, i.e.
    /// the viewport moves up (winit's [`MouseScrollDelta::LineDelta`]
    /// convention).
    ///
    /// [`MouseScrollDelta::LineDelta`]: winit::event::MouseScrollDelta::LineDelta
    WheelLines(f32),
    /// Wheel scroll in physical pixels; same sign convention as
    /// [`ScrollInput::WheelLines`].
    WheelPixels(f32),
}

/// The vertical scroll state of one presented page: the document y shown at
/// the top of the viewport, clamped to `[0, content_height -
/// viewport_height]` (a page that fits never scrolls).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollState {
    /// Document y coordinate shown at the top of the viewport (>= 0).
    offset_y: f32,
    /// Total document height in px (the root margin-box bottom).
    content_height: f32,
    /// Viewport height in px (the raster canvas height).
    viewport_height: f32,
}

impl ScrollState {
    /// Creates the state for a page of `content_height` px shown in a
    /// viewport of `viewport_height` px, starting at the top.
    pub(crate) fn new(content_height: f32, viewport_height: f32) -> Self {
        Self {
            offset_y: 0.0,
            content_height,
            viewport_height,
        }
    }

    /// The current scroll offset (document y at the top of the viewport).
    pub(crate) fn offset(&self) -> f32 {
        self.offset_y
    }

    /// The largest legal offset: how far the viewport can scroll down.
    pub(crate) fn max_offset(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    /// Scrolls to the absolute document y `target`, clamped to the legal
    /// range. Returns whether the offset changed.
    pub(crate) fn scroll_to(&mut self, target: f32) -> bool {
        let clamped = target.clamp(0.0, self.max_offset());
        let changed = clamped != self.offset_y;
        self.offset_y = clamped;
        changed
    }

    /// Scrolls by the signed delta (positive = viewport down the
    /// document), clamped. Returns whether the offset changed.
    pub(crate) fn scroll_by(&mut self, delta: f32) -> bool {
        self.scroll_to(self.offset_y + delta)
    }

    /// Updates the content and viewport dimensions after a re-layout or a
    /// viewport resize (leg 40, D48): re-clamps the offset to the new
    /// scrollable range. Returns whether the offset changed (the resize
    /// seam re-presents regardless — the report follows the other mutators'
    /// contract).
    pub(crate) fn resize(&mut self, content_height: f32, viewport_height: f32) -> bool {
        self.content_height = content_height;
        self.viewport_height = viewport_height;
        self.scroll_to(self.offset_y)
    }

    /// Applies one input, returning whether the offset changed (the window
    /// layer re-rasterizes only on a change).
    pub(crate) fn apply(&mut self, input: ScrollInput) -> bool {
        match input {
            ScrollInput::Up => self.scroll_by(-KEY_STEP_PX),
            ScrollInput::Down => self.scroll_by(KEY_STEP_PX),
            ScrollInput::PageUp => self.scroll_by(-self.viewport_height),
            ScrollInput::PageDown => self.scroll_by(self.viewport_height),
            ScrollInput::Home => self.scroll_to(0.0),
            ScrollInput::End => self.scroll_to(self.max_offset()),
            // Positive wheel delta = content moves down = viewport up.
            ScrollInput::WheelLines(lines) => self.scroll_by(-lines * WHEEL_LINE_PX),
            ScrollInput::WheelPixels(px) => self.scroll_by(-px),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_not_scroll_when_the_content_fits_the_viewport() {
        // A 360 px page in a 360 px viewport: every input is a no-op.
        let mut state = ScrollState::new(360.0, 360.0);
        assert_eq!(state.max_offset(), 0.0);
        for input in [
            ScrollInput::Down,
            ScrollInput::PageDown,
            ScrollInput::End,
            ScrollInput::WheelLines(1.0),
            ScrollInput::WheelPixels(120.0),
        ] {
            assert!(!state.apply(input), "{input:?} must not change the offset");
        }
        assert_eq!(state.offset(), 0.0);
    }

    #[test]
    fn should_clamp_scroll_to_the_content_bounds() {
        let mut state = ScrollState::new(1000.0, 360.0);
        assert_eq!(state.max_offset(), 640.0);
        assert!(state.scroll_to(2000.0));
        assert_eq!(state.offset(), 640.0, "clamped to the maximum offset");
        assert!(state.scroll_to(-50.0));
        assert_eq!(state.offset(), 0.0, "clamped to the top");
        assert!(
            !state.scroll_to(0.0),
            "no change when already at the target"
        );
    }

    #[test]
    fn should_map_arrow_keys_to_one_key_step() {
        let mut state = ScrollState::new(1000.0, 360.0);
        state.scroll_to(100.0);
        assert!(state.apply(ScrollInput::Down));
        assert_eq!(state.offset(), 100.0 + KEY_STEP_PX);
        assert!(state.apply(ScrollInput::Up));
        assert_eq!(state.offset(), 100.0);
    }

    #[test]
    fn should_map_page_keys_to_one_viewport_step() {
        let mut state = ScrollState::new(2000.0, 360.0);
        assert!(state.apply(ScrollInput::PageDown));
        assert_eq!(state.offset(), 360.0);
        assert!(state.apply(ScrollInput::PageUp));
        assert_eq!(state.offset(), 0.0);
    }

    #[test]
    fn should_map_home_and_end_to_the_document_bounds() {
        let mut state = ScrollState::new(1000.0, 360.0);
        assert!(state.apply(ScrollInput::End));
        assert_eq!(state.offset(), 640.0);
        assert!(state.apply(ScrollInput::Home));
        assert_eq!(state.offset(), 0.0);
    }

    #[test]
    fn should_treat_positive_wheel_lines_as_content_moving_down() {
        // winit: positive wheel delta = content moves down = viewport up.
        let mut state = ScrollState::new(1000.0, 360.0);
        state.scroll_to(100.0);
        assert!(state.apply(ScrollInput::WheelLines(-1.0)));
        assert_eq!(state.offset(), 100.0 + WHEEL_LINE_PX);
        assert!(state.apply(ScrollInput::WheelLines(1.0)));
        assert_eq!(state.offset(), 100.0);
    }

    #[test]
    fn should_scroll_wheel_pixels_directly() {
        let mut state = ScrollState::new(1000.0, 360.0);
        state.scroll_to(200.0);
        assert!(state.apply(ScrollInput::WheelPixels(120.0)));
        assert_eq!(state.offset(), 80.0, "positive px = viewport up");
        assert!(state.apply(ScrollInput::WheelPixels(-120.0)));
        assert_eq!(state.offset(), 200.0);
    }

    // --- The resize seam (leg 40, D48) ----------------------------------------

    #[test]
    fn should_reclamp_the_offset_when_the_viewport_grows_past_the_content() {
        let mut state = ScrollState::new(500.0, 360.0); // max offset 140
        assert!(state.scroll_to(140.0));
        // A taller viewport than the content: no range, the offset
        // re-clamps to 0.
        assert!(state.resize(500.0, 600.0));
        assert_eq!(state.offset(), 0.0);
        // The range stays clamped while it fits (no change, no re-present).
        assert!(!state.resize(500.0, 600.0));
    }

    #[test]
    fn should_track_the_resized_dimensions_in_the_scrollable_range() {
        let mut state = ScrollState::new(200.0, 360.0); // fits: no range
        assert_eq!(state.max_offset(), 0.0);
        // Taller content opens a range; the clamp follows it.
        state.resize(1000.0, 360.0);
        assert_eq!(state.max_offset(), 640.0);
        assert!(state.scroll_by(700.0));
        assert_eq!(state.offset(), 640.0);
        // Shorter content re-clamps the offset back into the new range.
        assert!(state.resize(400.0, 360.0));
        assert_eq!(state.offset(), 40.0);
    }
}
