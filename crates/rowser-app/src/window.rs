//! Windowed mode: the winit event loop presenting a page — the placeholder,
//! or the real content of an HTML file given as a positional argument (leg
//! 17, docs/decisions.md D36) — through the wgpu backend (D4, D26), with
//! the D4 empty-window fallback when no usable GPU exists.
//!
//! Lifecycle (D26): [`GpuBackend::probe`] runs first and never touches the
//! window — its failure means "no usable GPU" and the window stays as the
//! plain empty window (the deterministic CPU path remains the screenshot
//! gate's reference). On success the window is moved into the renderer
//! (winit keeps the platform window alive while the surface lives), so the
//! renderer must stay alive for the whole run. A runtime swapchain failure
//! degrades once: the window stays, rendering stops, the run still exits
//! cleanly.
//!
//! Interaction (leg 18, D37; leg 21): keyboard (arrow/page/home/end),
//! wheel, and left-click events drive the pure state machines —
//! [`crate::scroll::ScrollState`] for scrolling and [`crate::hit`] for
//! hit-testing and focus. A real content page re-rasterizes its built
//! display list on scroll (translate + raster, no re-layout) and rebuilds
//! it on a focus change (the ring paints in document coordinates and
//! translates with the list). The placeholder page fits the canvas, so
//! input is a no-op on it.
//!
//! v0 semantics: the page is rasterized once at
//! [`SAMPLE_WIDTH`] x [`SAMPLE_HEIGHT`] and stretched (nearest-neighbor) to
//! the surface; the scale factor is ignored (the surface is sized in
//! physical pixels). Relayout on resize is a later slice. Clicks map the
//! last [`WindowEvent::CursorMoved`] position through the same stretch
//! and scroll offset onto document coordinates before hit-testing
//! ([`crate::hit::window_to_document`]).

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::error::{EventLoopError, OsError};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};

use rowser_layout::TextContext;
use rowser_render::{Framebuffer, GpuBackend, GpuError, GpuRenderer};

use crate::content::{self, ContentError, Page};
use crate::hit::{self, FocusState};
use crate::sample::{SAMPLE_FONT, SAMPLE_HEIGHT, SAMPLE_WIDTH, sample_page};
use crate::scroll::{ScrollInput, ScrollState};

/// Title of the window.
const WINDOW_TITLE: &str = "rowser";

/// Why the windowed mode failed to start or run.
#[derive(Debug)]
pub(crate) enum WindowError {
    /// The platform event loop could not be created (e.g. no display server).
    EventLoop(EventLoopError),
    /// The OS refused to create the window.
    Window(OsError),
    /// Reading the window's HTML file failed (bad path, permissions, IO,
    /// non-UTF-8). Resolved before the event loop starts, so it is fatal
    /// without consuming the window (D36).
    Read(std::io::Error),
    /// The content pipeline failed over the window's HTML file (D36).
    Content(ContentError),
    /// wgpu rendering failed after the window had been consumed by the
    /// renderer (fatal; nothing is left to show).
    Gpu(GpuError),
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventLoop(err) => write!(f, "failed to create the event loop: {err}"),
            Self::Window(err) => write!(f, "failed to create the window: {err}"),
            Self::Read(err) => write!(f, "failed to read the HTML file: {err}"),
            Self::Content(err) => write!(f, "{err}"),
            Self::Gpu(err) => write!(f, "windowed rendering failed: {err}"),
        }
    }
}

impl std::error::Error for WindowError {}

/// Application state for the windowed run.
struct WindowApp {
    /// Instant at which the loop exits itself; `None` runs until the window
    /// closes.
    deadline: Option<Instant>,
    /// First fatal error, reported to the caller after the loop exits.
    failure: Option<WindowError>,
    /// Platform window, kept alive only in fallback mode. In GPU mode the
    /// renderer owns it (via the surface's handle target), so this stays
    /// `None` and the window is identified by [`Self::window_id`].
    window: Option<Window>,
    /// Id of the window this app owns, for event routing.
    window_id: Option<WindowId>,
    /// The wgpu renderer, `Some` when the GPU path is active. Dropped only
    /// when the run ends (dropping it would close the window).
    renderer: Option<GpuRenderer>,
    /// Set after a runtime swapchain failure: stop rendering, keep the
    /// window (D26 degrade-once policy).
    degraded: bool,
    /// The built page to present: the real content's display list (scroll
    /// re-rasterizes it, D37) or `None` for the placeholder, which fits the
    /// canvas and never scrolls.
    page: Option<Page>,
    /// The scroll state of the presented page (D37); the placeholder's
    /// state has zero scrollable range.
    scroll: ScrollState,
    /// The focus state of the presented page (leg 21): which run a click
    /// focused; nothing is focusable on the placeholder.
    focus: FocusState,
    /// The last cursor position in window coordinates (physical px,
    /// window top-left — winit's [`WindowEvent::CursorMoved`] space);
    /// `MouseInput` carries no position, so a press consumes the last one.
    cursor: Option<PhysicalPosition<f64>>,
    /// The surface size in physical px (the stretch denominator for click
    /// mapping, D26 v0); `(0, 0)` until the window reports a size.
    surface: (u32, u32),
    /// The page to present: the placeholder raster (no `html` argument) or
    /// the real content raster at the current scroll offset (leg 17, D36;
    /// leg 18, D37), stretched to the surface (D26 v0 semantics).
    framebuffer: Framebuffer,
}

impl WindowApp {
    /// Presents one frame when the GPU path is active (no-op in fallback
    /// mode or after degrading).
    fn render_frame(&mut self) {
        if self.degraded {
            return;
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        if let Err(err) = renderer.render() {
            // Degrade once (D26): keep the window, stop presenting.
            eprintln!("rowser-app: swapchain degraded ({err}); keeping window without rendering");
            self.degraded = true;
        }
    }

    /// Applies one scroll input: on a change, re-rasterizes the built page
    /// at the new offset and re-uploads (D37). No-op without a built page.
    fn apply_scroll(&mut self, input: ScrollInput) {
        if !self.scroll.apply(input) {
            return;
        }
        let Some(page) = self.page.as_ref() else {
            return;
        };
        self.framebuffer = content::raster(page, self.scroll.offset(), SAMPLE_WIDTH, SAMPLE_HEIGHT);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.upload(&self.framebuffer);
        }
        self.render_frame();
    }

    /// Maps a pressed named key onto a scroll input (D37).
    fn scroll_input(key: &Key) -> Option<ScrollInput> {
        match key {
            Key::Named(NamedKey::ArrowUp) => Some(ScrollInput::Up),
            Key::Named(NamedKey::ArrowDown) => Some(ScrollInput::Down),
            Key::Named(NamedKey::PageUp) => Some(ScrollInput::PageUp),
            Key::Named(NamedKey::PageDown) => Some(ScrollInput::PageDown),
            Key::Named(NamedKey::Home) => Some(ScrollInput::Home),
            Key::Named(NamedKey::End) => Some(ScrollInput::End),
            _ => None,
        }
    }

    /// Applies one left-click (leg 21): maps the last cursor position onto
    /// document coordinates (the D26 v0 stretch plus the D37 scroll
    /// offset), hit-tests the laid-out tree over the D39 fragments, and on
    /// a focus change rebuilds the display list with the new focus and
    /// re-presents. A no-op without a built page, a known cursor position,
    /// or a degenerate surface.
    fn apply_click(&mut self) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let Some(cursor) = self.cursor else {
            return;
        };
        let Some((x, y)) = hit::window_to_document(
            cursor.x,
            cursor.y,
            self.surface,
            self.scroll.offset(),
            (SAMPLE_WIDTH, SAMPLE_HEIGHT),
        ) else {
            return;
        };
        let target = hit::hit_test(page.result(), x, y);
        if !self.focus.click(target.as_ref()) {
            return;
        }
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        if let Err(err) = page.rebuild(self.focus.focused().map(|path| path.as_slice()), &text) {
            // The build-time rasterization of the same content already
            // succeeded, so this signals an internal inconsistency (D35):
            // keep the last frame and the window (D26 degrade policy).
            eprintln!("rowser-app: focus rebuild failed ({err}); keeping the last frame");
            return;
        }
        self.framebuffer = content::raster(page, self.scroll.offset(), SAMPLE_WIDTH, SAMPLE_HEIGHT);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.upload(&self.framebuffer);
        }
        self.render_frame();
    }
}

impl ApplicationHandler for WindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // `resumed` also fires after a suspension resume; set up once.
        if self.window.is_some() || self.renderer.is_some() {
            return;
        }
        let window =
            match event_loop.create_window(WindowAttributes::default().with_title(WINDOW_TITLE)) {
                Ok(window) => window,
                Err(err) => {
                    self.failure = Some(WindowError::Window(err));
                    event_loop.exit();
                    return;
                }
            };
        self.window_id = Some(window.id());
        let size = window.inner_size();
        self.surface = (size.width, size.height);
        match GpuBackend::probe() {
            Err(err) => {
                // No usable GPU: keep the empty window (D4 fallback). The
                // window is untouched by the probe, so it survives.
                println!("rowser-app: wgpu unavailable ({err}); empty-window fallback (D4)");
                self.window = Some(window);
            }
            Ok(backend) => {
                // The renderer takes ownership of the window (surface handle
                // target); a failure here consumes it and is fatal.
                match backend.attach(window) {
                    Ok(mut renderer) => {
                        println!(
                            "rowser-app: wgpu rendering active (adapter: {})",
                            renderer.adapter_name()
                        );
                        renderer.resize_surface(size.width, size.height);
                        renderer.upload(&self.framebuffer);
                        self.renderer = Some(renderer);
                        self.render_frame();
                    }
                    Err(err) => {
                        self.failure = Some(WindowError::Gpu(err));
                        event_loop.exit();
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window_id != Some(window_id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.surface = (size.width, size.height);
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize_surface(size.width, size.height);
                }
                self.render_frame();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some(position);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if state == ElementState::Pressed && button == MouseButton::Left {
                    self.apply_click();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && let Some(input) = Self::scroll_input(&event.logical_key)
                {
                    self.apply_scroll(input);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => match delta {
                // Positive delta = content moves down = viewport up (D37).
                MouseScrollDelta::LineDelta(_, y) => self.apply_scroll(ScrollInput::WheelLines(y)),
                MouseScrollDelta::PixelDelta(px) => {
                    self.apply_scroll(ScrollInput::WheelPixels(px.y as f32))
                }
            },
            WindowEvent::RedrawRequested => self.render_frame(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(deadline) = self.deadline else {
            return;
        };
        if Instant::now() >= deadline {
            event_loop.exit();
        } else {
            // Re-arm: a consumed `WaitUntil` wakes only once.
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        }
    }
}

/// Run the windowed mode until the window closes, or until `exit_after`
/// elapses (bounded exit for headless/CI runs).
///
/// Presents the placeholder page, or the real content of the HTML file at
/// `html` when given (leg 17, D36), through the wgpu backend when a usable
/// GPU exists; otherwise keeps the plain empty window (D4 fallback).
/// `initial_scroll` (px) is the starting scroll offset, clamped to the
/// page's scrollable range (leg 18, D37); keyboard and wheel events scroll
/// the real content page from there.
///
/// # Errors
///
/// Returns [`WindowError::Read`] or [`WindowError::Content`] if `html` is
/// given but cannot be read or rendered — resolved before the event loop
/// starts, so no window is created — [`WindowError::EventLoop`] if the
/// event loop cannot be created or run, [`WindowError::Window`] if window
/// creation fails, and [`WindowError::Gpu`] if wgpu rendering fails after
/// the window was consumed (the window cannot be shown afterwards).
pub(crate) fn run(
    exit_after: Option<Duration>,
    html: Option<&Path>,
    initial_scroll: f32,
) -> Result<(), WindowError> {
    // Resolve the page before the event loop starts (D36): a missing or
    // invalid file fails fast with a clear error instead of opening a
    // window that cannot show the requested content.
    let (page, scroll, framebuffer) = match html {
        Some(path) => {
            let html_text = fs::read_to_string(path).map_err(WindowError::Read)?;
            let text = TextContext {
                font_data: SAMPLE_FONT,
                face_index: 0,
            };
            let page =
                content::build(&html_text, SAMPLE_WIDTH, &text).map_err(WindowError::Content)?;
            let mut scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
            scroll.scroll_to(initial_scroll);
            let framebuffer = content::raster(&page, scroll.offset(), SAMPLE_WIDTH, SAMPLE_HEIGHT);
            (Some(page), scroll, framebuffer)
        }
        None => {
            // The placeholder fits the canvas exactly: no scrollable range
            // (D37), so input is a no-op on it.
            let mut fb = Framebuffer::new(SAMPLE_WIDTH, SAMPLE_HEIGHT);
            sample_page(SAMPLE_WIDTH, SAMPLE_HEIGHT).rasterize(&mut fb);
            (
                None,
                ScrollState::new(SAMPLE_HEIGHT as f32, SAMPLE_HEIGHT as f32),
                fb,
            )
        }
    };
    let event_loop = EventLoop::new().map_err(WindowError::EventLoop)?;
    let mut app = WindowApp {
        deadline: exit_after.map(|duration| Instant::now() + duration),
        failure: None,
        window: None,
        window_id: None,
        renderer: None,
        degraded: false,
        page,
        scroll,
        focus: FocusState::new(),
        cursor: None,
        surface: (0, 0),
        framebuffer,
    };
    if let Some(deadline) = app.deadline {
        event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
    }
    event_loop
        .run_app(&mut app)
        .map_err(WindowError::EventLoop)?;
    match app.failure {
        Some(err) => Err(err),
        None => {
            println!("rowser-app window closed (v{})", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_render::Color;

    #[test]
    fn should_fail_fast_when_the_html_file_cannot_be_read() {
        // The page is resolved before the event loop starts (D36), so a
        // missing file fails deterministically without a display.
        let err = run(None, Some(Path::new("/nonexistent/rowser-page.html")), 0.0)
            .expect_err("a missing HTML file must fail the run");
        assert!(matches!(err, WindowError::Read(_)), "got {err:?}");
    }

    /// Builds a windowed app over `html` at the fixed canvas (no GPU,
    /// no window): the click path drives the same state the event loop
    /// would (leg 21).
    fn app_over(html: &str) -> WindowApp {
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page = content::build(html, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            scroll,
            focus: FocusState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            framebuffer,
        }
    }

    #[test]
    fn should_focus_a_link_clicked_at_its_fragment() {
        // The ring fixture's shape: div margin 20 wrapping an anchor
        // "AB" — the run's fragment is (20, 20, 17.6, 16.0) at the
        // document origin; the surface maps 1:1 at scroll 0.
        let html = "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";
        let mut app = app_over(html);
        // Click inside the anchor's fragment: it focuses and the ring
        // paints into the re-presented framebuffer.
        app.cursor = Some(PhysicalPosition::new(25.0, 28.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the clicked link focuses (path {:?})",
            app.focus.focused()
        );
        let ring = Color::new(0, 95, 204, 255);
        assert_eq!(
            app.framebuffer.pixel(19, 19),
            Some(ring),
            "the ring's top strip reaches the framebuffer"
        );
        // Click far from any fragment: focus clears and the ring goes.
        app.cursor = Some(PhysicalPosition::new(500.0, 300.0));
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "a miss blurs");
        assert_eq!(app.framebuffer.pixel(19, 19), Some(Color::WHITE));
    }

    #[test]
    fn should_ignore_clicks_without_a_cursor_position_or_page() {
        // A press before any CursorMoved (or on the placeholder) is a
        // no-op, not a panic.
        let mut app = app_over("<div><a href=\"x\">AB</a></div>");
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "no cursor position: no hit");
        app.cursor = Some(PhysicalPosition::new(5.0, 5.0));
        app.surface = (0, 0);
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "degenerate surface: no hit");
    }
}
