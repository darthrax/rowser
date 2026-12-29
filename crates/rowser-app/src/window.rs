//! Empty-window mode: the winit event loop and OS window (Phase 0).
//!
//! Rendering arrives in Phase 1 (docs/from-scratch-plan.md §4); this module
//! only proves event-loop startup, window creation, close handling, and
//! deterministic bounded exit for headless/CI runs (`--exit-after`).

use std::fmt;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::error::{EventLoopError, OsError};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

/// Title of the empty window.
const WINDOW_TITLE: &str = "rowser";

/// Why the empty-window mode failed to start or run.
#[derive(Debug)]
pub(crate) enum WindowError {
    /// The platform event loop could not be created (e.g. no display server).
    EventLoop(EventLoopError),
    /// The OS refused to create the window.
    Window(OsError),
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventLoop(err) => write!(f, "failed to create the event loop: {err}"),
            Self::Window(err) => write!(f, "failed to create the window: {err}"),
        }
    }
}

impl std::error::Error for WindowError {}

/// Application state for the empty-window run.
struct EmptyWindowApp {
    /// Instant at which the loop exits itself; `None` runs until the window
    /// closes.
    deadline: Option<Instant>,
    /// The owned window, kept alive for the whole run (dropping it would
    /// destroy the window).
    window: Option<Window>,
    /// First fatal error, reported to the caller after the loop exits.
    failure: Option<WindowError>,
}

impl ApplicationHandler for EmptyWindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // `resumed` also fires after a suspension resume; create the window
        // only once.
        if self.window.is_some() {
            return;
        }
        match event_loop.create_window(WindowAttributes::default().with_title(WINDOW_TITLE)) {
            Ok(window) => {
                println!("rowser-app window open (id {:?})", window.id());
                self.window = Some(window);
            }
            Err(err) => {
                self.failure = Some(WindowError::Window(err));
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let is_own_window = self.window.as_ref().is_some_and(|w| w.id() == window_id);
        if is_own_window && matches!(event, WindowEvent::CloseRequested) {
            event_loop.exit();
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

/// Run the empty-window mode until the window closes, or until `exit_after`
/// elapses (bounded exit for headless/CI runs).
///
/// # Errors
///
/// Returns [`WindowError::EventLoop`] if the event loop cannot be created or
/// run, and [`WindowError::Window`] if window creation fails. On success the
/// window simply existed and closed cleanly — nothing is painted yet
/// (Phase 1 adds rendering).
pub(crate) fn run(exit_after: Option<Duration>) -> Result<(), WindowError> {
    let event_loop = EventLoop::new().map_err(WindowError::EventLoop)?;
    let mut app = EmptyWindowApp {
        deadline: exit_after.map(|duration| Instant::now() + duration),
        window: None,
        failure: None,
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
