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
//! v0 semantics: the page is rasterized once at
//! [`SAMPLE_WIDTH`] x [`SAMPLE_HEIGHT`] and stretched (nearest-neighbor) to
//! the surface; the scale factor is ignored (the surface is sized in
//! physical pixels). Relayout on resize and events/scroll are later slices.

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::error::{EventLoopError, OsError};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use rowser_layout::TextContext;
use rowser_render::{Framebuffer, GpuBackend, GpuError, GpuRenderer};

use crate::content::{ContentError, render};
use crate::sample::{SAMPLE_FONT, SAMPLE_HEIGHT, SAMPLE_WIDTH, sample_page};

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
    /// The page to present: the placeholder raster (no `html` argument) or
    /// the real content raster (leg 17, D36), produced once before the
    /// event loop starts and stretched to the surface (D26 v0 semantics).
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
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize_surface(size.width, size.height);
                }
                self.render_frame();
            }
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
///
/// # Errors
///
/// Returns [`WindowError::Read`] or [`WindowError::Content`] if `html` is
/// given but cannot be read or rendered — resolved before the event loop
/// starts, so no window is created — [`WindowError::EventLoop`] if the
/// event loop cannot be created or run, [`WindowError::Window`] if window
/// creation fails, and [`WindowError::Gpu`] if wgpu rendering fails after
/// the window was consumed (the window cannot be shown afterwards).
pub(crate) fn run(exit_after: Option<Duration>, html: Option<&Path>) -> Result<(), WindowError> {
    // Resolve the page before the event loop starts (D36): a missing or
    // invalid file fails fast with a clear error instead of opening a
    // window that cannot show the requested content.
    let framebuffer = match html {
        Some(path) => {
            let html_text = fs::read_to_string(path).map_err(WindowError::Read)?;
            let text = TextContext {
                font_data: SAMPLE_FONT,
                face_index: 0,
            };
            render(&html_text, SAMPLE_WIDTH, SAMPLE_HEIGHT, &text).map_err(WindowError::Content)?
        }
        None => {
            let mut fb = Framebuffer::new(SAMPLE_WIDTH, SAMPLE_HEIGHT);
            sample_page(SAMPLE_WIDTH, SAMPLE_HEIGHT).rasterize(&mut fb);
            fb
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

    #[test]
    fn should_fail_fast_when_the_html_file_cannot_be_read() {
        // The page is resolved before the event loop starts (D36), so a
        // missing file fails deterministically without a display.
        let err = run(None, Some(Path::new("/nonexistent/rowser-page.html")))
            .expect_err("a missing HTML file must fail the run");
        assert!(matches!(err, WindowError::Read(_)), "got {err:?}");
    }
}
