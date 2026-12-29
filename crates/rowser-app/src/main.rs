//! Browser binary entry point.
//!
//! Modes: a headless-safe smoke entry (`--smoke`), `--version`, the windowed
//! event loop (default mode, `--exit-after <ms>` for headless/CI runs) which
//! presents the placeholder page through the wgpu backend when a usable GPU
//! exists and falls back to the empty window otherwise (docs/decisions.md
//! D4/D26), a headless screenshot of the placeholder page (`--screenshot
//! <path>`, D24), and a headless real-content render of an HTML file
//! (`--render <html> <png>`, D35).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

mod page;
mod render_page;
mod sample;
mod screenshot;
mod window;

/// Command-line mode selected by the arguments passed to the binary.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    /// Print a smoke-ok line and exit successfully (gate smoke check).
    Smoke,
    /// Print the binary version and exit successfully.
    Version,
    /// Open the window — presenting the placeholder page through wgpu when
    /// possible — and run the event loop; `exit_after` optionally bounds the
    /// run for headless/CI use (`None` = run until the window closes).
    Window { exit_after: Option<Duration> },
    /// Render the placeholder page headlessly to a PNG at `path` (no window,
    /// no display needed; docs/decisions.md D24).
    Screenshot { path: PathBuf },
    /// Render the HTML file at `html` headlessly to a PNG at `png` through
    /// the real content pipeline (parse -> style -> layout -> display list ->
    /// rasterizer; docs/decisions.md D35).
    Render { html: PathBuf, png: PathBuf },
    /// Print usage to stderr and exit with a usage error code.
    Usage,
}

/// Map CLI arguments to a [`Mode`]; anything unrecognized falls back to usage.
fn parse(args: &[String]) -> Mode {
    match args {
        [one] if one == "--smoke" => Mode::Smoke,
        [one] if one == "--version" => Mode::Version,
        [] => Mode::Window { exit_after: None },
        [flag, value] if flag == "--exit-after" => match value.parse::<u64>() {
            Ok(ms) if ms > 0 => Mode::Window {
                exit_after: Some(Duration::from_millis(ms)),
            },
            _ => Mode::Usage,
        },
        [flag, value] if flag == "--screenshot" && !value.is_empty() => Mode::Screenshot {
            path: PathBuf::from(value),
        },
        [flag, html, png] if flag == "--render" && !html.is_empty() && !png.is_empty() => {
            Mode::Render {
                html: PathBuf::from(html),
                png: PathBuf::from(png),
            }
        }
        _ => Mode::Usage,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args) {
        Mode::Smoke => {
            println!("rowser-app smoke ok (v{})", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Mode::Version => {
            println!("rowser-app v{}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Mode::Window { exit_after } => match window::run(exit_after) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("rowser-app: {err}");
                ExitCode::FAILURE
            }
        },
        Mode::Screenshot { path } => match screenshot::run(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("rowser-app: {err}");
                ExitCode::FAILURE
            }
        },
        Mode::Render { html, png } => match render_page::run(&html, &png) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("rowser-app: {err}");
                ExitCode::FAILURE
            }
        },
        Mode::Usage => {
            eprintln!(
                "usage: rowser-app [--smoke | --version | --exit-after <ms> \
                 | --screenshot <path> | --render <html> <png>]"
            );
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, parse};
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn should_accept_smoke_flag() {
        assert_eq!(parse(&["--smoke".to_string()]), Mode::Smoke);
    }

    #[test]
    fn should_accept_version_flag() {
        assert_eq!(parse(&["--version".to_string()]), Mode::Version);
    }

    #[test]
    fn should_start_window_mode_when_no_arguments() {
        assert_eq!(parse(&[]), Mode::Window { exit_after: None });
    }

    #[test]
    fn should_accept_exit_after_milliseconds() {
        assert_eq!(
            parse(&["--exit-after".to_string(), "250".to_string()]),
            Mode::Window {
                exit_after: Some(Duration::from_millis(250))
            }
        );
    }

    #[test]
    fn should_reject_zero_exit_after() {
        assert_eq!(
            parse(&["--exit-after".to_string(), "0".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_non_numeric_exit_after() {
        assert_eq!(
            parse(&["--exit-after".to_string(), "abc".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--exit-after".to_string(), "-5".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_exit_after_with_extra_arguments() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "100".to_string(),
                "extra".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_report_usage_for_unknown_flag() {
        assert_eq!(parse(&["--nope".to_string()]), Mode::Usage);
        assert_eq!(
            parse(&["extra".to_string(), "args".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_screenshot_path() {
        assert_eq!(
            parse(&["--screenshot".to_string(), "/tmp/shot.png".to_string()]),
            Mode::Screenshot {
                path: PathBuf::from("/tmp/shot.png")
            }
        );
    }

    #[test]
    fn should_reject_empty_screenshot_path() {
        assert_eq!(
            parse(&["--screenshot".to_string(), String::new()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_screenshot_with_extra_arguments() {
        assert_eq!(
            parse(&[
                "--screenshot".to_string(),
                "/tmp/shot.png".to_string(),
                "extra".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_render_with_html_and_png_paths() {
        assert_eq!(
            parse(&[
                "--render".to_string(),
                "fixtures/site-smoke/styles.html".to_string(),
                "/tmp/styles.png".to_string()
            ]),
            Mode::Render {
                html: PathBuf::from("fixtures/site-smoke/styles.html"),
                png: PathBuf::from("/tmp/styles.png"),
            }
        );
    }

    #[test]
    fn should_reject_render_without_png_path() {
        assert_eq!(
            parse(&["--render".to_string(), "page.html".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_render_with_empty_paths() {
        assert_eq!(
            parse(&[
                "--render".to_string(),
                String::new(),
                "/tmp/out.png".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--render".to_string(),
                "page.html".to_string(),
                String::new()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_render_with_extra_arguments() {
        assert_eq!(
            parse(&[
                "--render".to_string(),
                "page.html".to_string(),
                "out.png".to_string(),
                "extra".to_string()
            ]),
            Mode::Usage
        );
    }
}
