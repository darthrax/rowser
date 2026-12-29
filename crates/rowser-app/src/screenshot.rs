//! Headless screenshot mode: rasterize the placeholder page and write a PNG
//! file. No window, event loop, or display is involved, so the mode runs
//! anywhere (docs/decisions.md D24; Phase 1 exit gate in
//! docs/from-scratch-plan.md §4).

use std::fmt;
use std::fs;
use std::path::Path;

use rowser_render::{Framebuffer, PngError, encode_png};

use crate::sample::sample_page;

/// Fixed canvas width for screenshot runs (docs/decisions.md D24).
pub(crate) const SCREENSHOT_WIDTH: u32 = 640;
/// Fixed canvas height for screenshot runs (docs/decisions.md D24).
pub(crate) const SCREENSHOT_HEIGHT: u32 = 360;

/// Why a screenshot run failed.
#[derive(Debug)]
pub(crate) enum ScreenshotError {
    /// The PNG encoder failed (in practice only for impossible sizes).
    Encode(PngError),
    /// Writing the PNG file failed (bad path, permissions, disk).
    Write(std::io::Error),
}

impl fmt::Display for ScreenshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(err) => write!(f, "PNG encoding failed: {err}"),
            Self::Write(err) => write!(f, "failed to write the screenshot file: {err}"),
        }
    }
}

impl std::error::Error for ScreenshotError {}

/// Renders the placeholder page to `path` as a PNG file and reports the
/// result on stdout.
///
/// # Errors
///
/// Returns [`ScreenshotError::Encode`] if encoding fails and
/// [`ScreenshotError::Write`] if the file cannot be written.
pub(crate) fn run(path: &Path) -> Result<(), ScreenshotError> {
    let mut fb = Framebuffer::new(SCREENSHOT_WIDTH, SCREENSHOT_HEIGHT);
    sample_page(SCREENSHOT_WIDTH, SCREENSHOT_HEIGHT).rasterize(&mut fb);
    let png = encode_png(&fb).map_err(ScreenshotError::Encode)?;
    fs::write(path, png).map_err(ScreenshotError::Write)?;
    println!(
        "rowser-app screenshot written to {} ({}x{})",
        path.display(),
        SCREENSHOT_WIDTH,
        SCREENSHOT_HEIGHT
    );
    Ok(())
}
