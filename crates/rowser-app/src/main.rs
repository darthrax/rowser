//! Browser binary entry point.
//!
//! Modes: a headless-safe smoke entry (`--smoke`), `--version`, the windowed
//! event loop (default mode) which restores the session's newest recorded
//! visit on a bare launch (leg 142, C9 — the embedded default start page
//! (leg 42, docs/decisions.md D50) presents when no session is recorded or
//! the restore fails) — or the real content of an HTML file
//! given as a positional argument (leg 17, D36) — or the document fetched
//! from a `--url` URL (leg 61, D69) — or the internal history listing built
//! from the D136 visit store (`--history`, leg 131, D138) — or the internal
//! bookmark listing built from the D139 bookmark store (`--bookmarks`,
//! leg 133, D140) — or the internal download shelf built from the D142
//! download store (`--downloads`, leg 136, D143) — or the internal
//! settings page built from the D160 settings store (`--settings`,
//! leg 152, D160) — or the agent control surface binds on `--control
//! <port>` (leg 167, D49 — the charter P1 MCP control plane) — or the
//! WebDriver endpoint binds on `--webdriver <port>` (leg 168, D49/D176
//! — the charter P1 WebDriver surface) — or the standard MCP transports
//! bind (`--control-stdio`, leg 174, D182; `--control-http <port>`,
//! leg 176, D184) — through the
//! wgpu backend when a usable GPU exists and falls back to the empty window
//! otherwise (docs/decisions.md D4/D26); `--exit-after <ms>` bounds the run
//! for headless/CI use, a headless screenshot of the placeholder page
//! (`--screenshot <path>`, D24), and a headless real-content render of an
//! HTML file (`--render <html> <png>`, D35).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use rowser_net::Url;

mod band_font;
mod chrome;
mod content;
mod control;
mod control_http;
mod control_json;
mod control_stdio;
mod crash;
mod default_page;
mod form;
mod hit;
mod media;
mod media_paint;
mod page;
mod render_page;
mod sample;
mod screenshot;
mod scroll;
mod submit;
mod tabs;
mod webdriver;
mod webdriver_http;
mod window;
mod wpt;

/// Command-line mode selected by the arguments passed to the binary.
#[derive(Debug, PartialEq)]
enum Mode {
    /// Print a smoke-ok line and exit successfully (gate smoke check).
    Smoke,
    /// Print the binary version and exit successfully.
    Version,
    /// Open the window — presenting the embedded default start page (D50),
    /// or the real content of the HTML file at `html` when given (leg 17,
    /// D36), or the document fetched from `url` (leg 61, D69), through
    /// wgpu when possible — and run the event loop; `exit_after`
    /// optionally bounds the run for headless/CI use (`None` = run until
    /// the window closes). `html` and `url` are mutually exclusive (the
    /// parse enforces it).
    Window {
        html: Option<PathBuf>,
        /// The URL whose document the window presents (leg 61, D69) — the
        /// production navigation entry: the document is fetched before the
        /// event loop starts (the D36 fail-fast posture).
        url: Option<Url>,
        /// Present the internal history listing (leg 131, D138 — features.md
        /// C4's listing half): the windowed page builds from the D136 visit
        /// store instead of a document source. Mutually exclusive with the
        /// positional page and `--url` (one document source per run).
        history: bool,
        /// Present the internal bookmark listing (leg 133, D140 — features.md
        /// C5's listing half): the windowed page builds from the D139
        /// bookmark store instead of a document source. Mutually exclusive
        /// with the positional page, `--url`, and `--history` (one document
        /// source per run).
        bookmarks: bool,
        /// Present the internal download shelf (leg 136, D143 — features.md
        /// C6's listing half): the windowed page builds from the D142
        /// download store instead of a document source. Mutually exclusive
        /// with the positional page, `--url`, `--history`, and
        /// `--bookmarks` (one document source per run).
        downloads: bool,
        /// Present the internal settings page (leg 152, D160 — features.md
        /// C11's surface): the windowed page builds from the D160
        /// settings store instead of a document source. Mutually exclusive
        /// with the positional page, `--url`, `--history`, `--bookmarks`,
        /// and `--downloads` (one document source per run).
        settings: bool,
        /// Bind the agent control surface on the localhost port (leg
        /// 167, D49 — the charter P1 MCP control plane): the
        /// newline-delimited JSON-RPC listener the tick pumps. `None`
        /// is the default posture (the surface is opt-in).
        control: Option<u16>,
        /// Bind the agent control surface over stdin/stdout (leg 174,
        /// D182 — the charter P1 MCP control plane's first standard
        /// MCP transport): the newline-delimited JSON-RPC the tick
        /// pumps; stdout carries only the protocol (the transport's
        /// diagnostics ride stderr). `false` is the default posture
        /// (the surface is opt-in); the flag coexists with
        /// `--control`/`--webdriver`.
        control_stdio: bool,
        /// Bind the agent control surface as the MCP Streamable HTTP
        /// transport (leg 176, D184 — the charter P1 MCP control
        /// plane's second standard transport): the JSON-RPC 2.0 over
        /// HTTP POST on the localhost `/mcp` endpoint, the tick-pumped
        /// listener. `None` is the default posture (the surface is
        /// opt-in); the flag coexists with `--control`/
        /// `--control-stdio`/`--webdriver`.
        control_http: Option<u16>,
        /// Bind the WebDriver endpoint on the localhost port (leg
        /// 168, D49/D176 — the charter P1 WebDriver surface): the
        /// WebDriver classic wire protocol over the from-scratch
        /// HTTP/1.1 codec, the tick-pumped localhost listener. `None`
        /// is the default posture (the surface is opt-in); the flag
        /// coexists with `--control` (the two surfaces bind
        /// independently).
        webdriver: Option<u16>,
        exit_after: Option<Duration>,
        /// Initial scroll offset in px (leg 18, D37), clamped to the page's
        /// scrollable range; 0 = top.
        scroll: f32,
    },
    /// Render the placeholder page headlessly to a PNG at `path` (no window,
    /// no display needed; docs/decisions.md D24).
    Screenshot { path: PathBuf },
    /// Render the HTML file at `html` headlessly to a PNG at `png` through
    /// the real content pipeline (parse -> style -> layout -> display list ->
    /// rasterizer; docs/decisions.md D35).
    Render { html: PathBuf, png: PathBuf },
    /// Run one WPT candidate test headlessly (leg 128, the D131 run-half
    /// design): fetch + load `url` through the real page-load chain, drive
    /// the bounded tick loop, and probe the harness's `#summary` verdict —
    /// printing one `wpt: <VERDICT> <url>` line for the
    /// `scripts/wpt.sh run` orchestrator. `budget` bounds the whole test
    /// run (the D131 measurement: the harness's normal timeout is 10 s;
    /// the default covers it with margin).
    WptRun { url: Url, budget: Duration },
    /// Print usage to stderr and exit with a usage error code.
    Usage,
}

/// Map CLI arguments to a [`Mode`]; anything unrecognized falls back to usage.
fn parse(args: &[String]) -> Mode {
    match args {
        [one] if one == "--smoke" => Mode::Smoke,
        [one] if one == "--version" => Mode::Version,
        [flag, value] if flag == "--screenshot" && !value.is_empty() => Mode::Screenshot {
            path: PathBuf::from(value),
        },
        [flag, html, png] if flag == "--render" && !html.is_empty() && !png.is_empty() => {
            Mode::Render {
                html: PathBuf::from(html),
                png: PathBuf::from(png),
            }
        }
        [first, ..] if first == "--wpt-run" => wpt_mode(args).unwrap_or(Mode::Usage),
        _ => window_mode(args).unwrap_or(Mode::Usage),
    }
}

/// Parse the WPT-run mode (leg 128): `--wpt-run <url>` (required — the
/// parseable test URL) plus the optional `--budget <ms>` (the bounded
/// per-test budget — the default [`crate::wpt::WPT_DEFAULT_BUDGET`]
/// covers the harness's normal 10 s timeout with margin, the D131
/// measurement). Anything else — unknown flags, duplicates, empty or
/// non-positive values, an unparseable URL — is a usage error.
fn wpt_mode(args: &[String]) -> Option<Mode> {
    let mut url: Option<Url> = None;
    let mut budget: Option<Duration> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--wpt-run" => {
                if url.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                url = Some(Url::parse(value).ok()?);
                index += 2;
            }
            "--budget" => {
                if budget.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                let ms: u64 = value.parse().ok().filter(|ms| *ms > 0)?;
                budget = Some(Duration::from_millis(ms));
                index += 2;
            }
            _ => return None,
        }
    }
    Some(Mode::WptRun {
        url: url?,
        budget: budget.unwrap_or(crate::wpt::WPT_DEFAULT_BUDGET),
    })
}

/// Parse the window-mode arguments: an optional HTML positional (the page
/// to present), an optional `--url <url>` document source (leg 61, D69 —
/// mutually exclusive with the positional and `--history`), an optional
/// `--history` internal listing source (leg 131, D138 — mutually exclusive
/// with the other two), an optional `--bookmarks` internal listing source
/// (leg 133, D140), an optional `--downloads` internal shelf source (leg
/// 136, D143), an optional `--settings` internal settings source (leg
/// 152, D160), an optional `--exit-after <ms>` bound, and an optional
/// `--scroll <px>` initial offset, in any order. Anything else — unknown
/// flags, duplicate options, extra positionals, empty or non-positive
/// values, an unparseable URL — is a usage error.
fn window_mode(args: &[String]) -> Option<Mode> {
    let mut html: Option<PathBuf> = None;
    let mut url: Option<Url> = None;
    let mut history = false;
    let mut bookmarks = false;
    let mut downloads = false;
    let mut settings = false;
    let mut control: Option<u16> = None;
    let mut control_stdio = false;
    let mut control_http: Option<u16> = None;
    let mut webdriver: Option<u16> = None;
    let mut exit_after: Option<Duration> = None;
    let mut scroll: Option<f32> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--exit-after" => {
                if exit_after.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                let ms: u64 = value.parse().ok().filter(|ms| *ms > 0)?;
                exit_after = Some(Duration::from_millis(ms));
                index += 2;
            }
            "--scroll" => {
                if scroll.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                let px: f32 = value.parse().ok().filter(|px| *px >= 0.0)?;
                scroll = Some(px);
                index += 2;
            }
            "--url" => {
                if url.is_some() || html.is_some() || history || bookmarks || downloads || settings
                {
                    return None;
                }
                let value = args.get(index + 1)?;
                // Argument-level validation: the value must be a parseable
                // URL (the D65 model). Scheme support stays the net
                // stack's job — the connector fail-closes non-http/https
                // schemes at fetch time, before any window (D69).
                url = Some(Url::parse(value).ok()?);
                index += 2;
            }
            "--history" => {
                if history || html.is_some() || url.is_some() || bookmarks || downloads || settings
                {
                    return None;
                }
                history = true;
                index += 1;
            }
            "--bookmarks" => {
                if bookmarks || html.is_some() || url.is_some() || history || downloads || settings
                {
                    return None;
                }
                bookmarks = true;
                index += 1;
            }
            "--downloads" => {
                if downloads || html.is_some() || url.is_some() || history || bookmarks || settings
                {
                    return None;
                }
                downloads = true;
                index += 1;
            }
            "--settings" => {
                if settings || html.is_some() || url.is_some() || history || bookmarks || downloads
                {
                    return None;
                }
                settings = true;
                index += 1;
            }
            "--control" => {
                if control.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                // Argument-level validation: the value must be a whole
                // port number (the D65 model; port zero rides the
                // kernel's ephemeral allocation — the D67 shape).
                control = Some(value.parse().ok()?);
                index += 2;
            }
            "--control-stdio" => {
                if control_stdio {
                    return None;
                }
                // The stdio transport's flag (leg 174 — D182): no value
                // rides (the streams are the process's own); the flag
                // coexists with `--control`/`--webdriver`.
                control_stdio = true;
                index += 1;
            }
            "--control-http" => {
                if control_http.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                // Argument-level validation: the value must be a whole
                // port number (the D65 model; port zero rides the
                // kernel's ephemeral allocation — the D67 shape).
                control_http = Some(value.parse().ok()?);
                index += 2;
            }
            "--webdriver" => {
                if webdriver.is_some() {
                    return None;
                }
                let value = args.get(index + 1)?;
                // Argument-level validation: the value must be a whole
                // port number (the D65 model; port zero rides the
                // kernel's ephemeral allocation — the D67 shape).
                webdriver = Some(value.parse().ok()?);
                index += 2;
            }
            value if !value.is_empty() && !value.starts_with('-') => {
                if html.is_some() || url.is_some() || history || bookmarks || downloads || settings
                {
                    return None;
                }
                html = Some(PathBuf::from(value));
                index += 1;
            }
            _ => return None,
        }
    }
    Some(Mode::Window {
        html,
        url,
        history,
        bookmarks,
        downloads,
        settings,
        control,
        control_stdio,
        control_http,
        webdriver,
        exit_after,
        scroll: scroll.unwrap_or(0.0),
    })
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
        Mode::Window {
            html,
            url,
            history,
            bookmarks,
            downloads,
            settings,
            control,
            control_stdio,
            control_http,
            webdriver,
            exit_after,
            scroll,
        } => match window::run(
            exit_after,
            html.as_deref(),
            url.as_ref(),
            scroll,
            history,
            bookmarks,
            downloads,
            settings,
            control,
            control_stdio,
            control_http,
            webdriver,
        ) {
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
        Mode::WptRun { url, budget } => match window::run_wpt_entry(&url, budget) {
            Ok(outcome) => {
                println!("wpt: {} {url}", outcome.verdict.token());
                // The summary diagnostics ride stderr (the orchestrator
                // captures it as the run log) for the verdicts where
                // the harness's rendered text explains the outcome.
                if outcome.verdict != wpt::WptVerdict::Pass && !outcome.summary.is_empty() {
                    eprintln!(
                        "rowser-app: the summary the probe read: {}",
                        outcome.summary
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("rowser-app: {err}");
                ExitCode::FAILURE
            }
        },
        Mode::Usage => {
            eprintln!(
                "usage: rowser-app [--smoke | --version | [<html>] [--url <http-or-https-url>] \
                 [--history] [--bookmarks] [--downloads] [--settings] \
                 [--exit-after <ms>] [--scroll <px>] \
                 | --screenshot <path> | --render <html> <png> \
                 | --wpt-run <http-or-https-url> [--budget <ms>]]"
            );
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, parse};
    use rowser_net::Url;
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
    fn should_accept_the_control_port_flag() {
        // Leg 167 (D49): the control-surface flag rides the window mode
        // (the port parses whole; zero rides the ephemeral shape).
        assert_eq!(
            parse(&["--control".to_string(), "8080".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: Some(8080),
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_a_duplicate_control_flag() {
        // The duplicate-flag gate (the D65 posture — one surface per
        // concern).
        assert_eq!(
            parse(&[
                "--control".to_string(),
                "8080".to_string(),
                "--control".to_string(),
                "9090".to_string(),
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_the_control_stdio_flag() {
        // Leg 174 (D182): the standard MCP stdio transport's flag rides
        // the window mode (the surface is opt-in; stdout carries only
        // the JSON-RPC protocol — the transport's diagnostics ride
        // stderr).
        assert_eq!(
            parse(&["--control-stdio".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: true,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_a_duplicate_control_stdio_flag() {
        // The duplicate-flag gate (the D65 posture).
        assert_eq!(
            parse(&["--control-stdio".to_string(), "--control-stdio".to_string(),]),
            Mode::Usage
        );
    }

    #[test]
    fn should_ride_the_control_stdio_flag_with_the_control_port_flag() {
        // The flag coexists with `--control` — the two surfaces bind
        // independently (the D176 coexistence posture extends).
        match parse(&[
            "--control".to_string(),
            "8080".to_string(),
            "--control-stdio".to_string(),
        ]) {
            Mode::Window {
                control,
                control_stdio,
                ..
            } => {
                assert_eq!(control, Some(8080));
                assert!(control_stdio);
            }
            other => panic!("the window mode rides, got {other:?}"),
        }
    }

    #[test]
    fn should_accept_the_control_http_flag() {
        // Leg 176 (D184): the standard MCP Streamable HTTP transport's
        // flag rides the window mode (the port parses whole; zero rides
        // the kernel's ephemeral allocation — the D67 shape).
        assert_eq!(
            parse(&["--control-http".to_string(), "9090".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: Some(9090),
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_a_duplicate_control_http_flag() {
        // The duplicate-flag gate (the D65 posture — one surface per
        // concern).
        assert_eq!(
            parse(&[
                "--control-http".to_string(),
                "9090".to_string(),
                "--control-http".to_string(),
                "8080".to_string(),
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_the_control_http_flag_beside_the_other_surfaces() {
        // The flag coexists with the control line transport + the stdio
        // transport + the WebDriver endpoint (the surfaces bind
        // independently — the D182 coexistence posture extends).
        assert_eq!(
            parse(&[
                "--control".to_string(),
                "8080".to_string(),
                "--control-stdio".to_string(),
                "--control-http".to_string(),
                "9090".to_string(),
                "--webdriver".to_string(),
                "7070".to_string(),
            ]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: Some(8080),
                control_stdio: true,
                control_http: Some(9090),
                webdriver: Some(7070),
            }
        );
    }

    #[test]
    fn should_accept_the_webdriver_port_flag() {
        // Leg 168 (D49/D176): the WebDriver-endpoint flag rides the
        // window mode (the port parses whole; zero rides the ephemeral
        // shape; the flag coexists with `--control` — the two surfaces
        // bind independently).
        assert_eq!(
            parse(&["--webdriver".to_string(), "8080".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: Some(8080),
            }
        );
    }

    #[test]
    fn should_reject_a_duplicate_webdriver_flag() {
        // The duplicate-flag gate (the D65 posture).
        assert_eq!(
            parse(&[
                "--webdriver".to_string(),
                "8080".to_string(),
                "--webdriver".to_string(),
                "9090".to_string(),
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_start_window_mode_when_no_arguments() {
        assert_eq!(
            parse(&[]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_exit_after_milliseconds() {
        assert_eq!(
            parse(&["--exit-after".to_string(), "250".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_open_window_with_a_positional_html_page() {
        assert_eq!(
            parse(&["page.html".to_string()]),
            Mode::Window {
                html: Some(PathBuf::from("page.html")),
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_exit_after_before_the_html_page() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "page.html".to_string()
            ]),
            Mode::Window {
                html: Some(PathBuf::from("page.html")),
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_exit_after_after_the_html_page() {
        assert_eq!(
            parse(&[
                "page.html".to_string(),
                "--exit-after".to_string(),
                "250".to_string()
            ]),
            Mode::Window {
                html: Some(PathBuf::from("page.html")),
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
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
    fn should_reject_two_positional_pages() {
        assert_eq!(
            parse(&["a.html".to_string(), "b.html".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_exit_after() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "1".to_string(),
                "--exit-after".to_string(),
                "2".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_unknown_flag_in_window_mode() {
        assert_eq!(
            parse(&["page.html".to_string(), "--nope".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_empty_positional_page() {
        assert_eq!(parse(&[String::new()]), Mode::Usage);
    }

    #[test]
    fn should_accept_scroll_pixels() {
        assert_eq!(
            parse(&[
                "page.html".to_string(),
                "--scroll".to_string(),
                "250".to_string()
            ]),
            Mode::Window {
                html: Some(PathBuf::from("page.html")),
                url: None,
                exit_after: None,
                scroll: 250.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_scroll_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "500".to_string(),
                "--scroll".to_string(),
                "0".to_string(),
                "page.html".to_string()
            ]),
            Mode::Window {
                html: Some(PathBuf::from("page.html")),
                url: None,
                exit_after: Some(Duration::from_millis(500)),
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_invalid_scroll_values() {
        for value in ["abc", "-5", ""] {
            assert_eq!(
                parse(&[
                    "page.html".to_string(),
                    "--scroll".to_string(),
                    value.to_string()
                ]),
                Mode::Usage,
                "--scroll {value:?} must be a usage error"
            );
        }
    }

    #[test]
    fn should_reject_duplicate_scroll() {
        assert_eq!(
            parse(&[
                "--scroll".to_string(),
                "1".to_string(),
                "--scroll".to_string(),
                "2".to_string()
            ]),
            Mode::Usage
        );
        // Even a zero-valued duplicate is a usage error.
        assert_eq!(
            parse(&[
                "--scroll".to_string(),
                "0".to_string(),
                "--scroll".to_string(),
                "0".to_string()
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
    fn should_accept_url_flag_in_window_mode() {
        // The URL entry (leg 61, D69): `--url <url>` opens the window on
        // the document fetched from the URL — the production navigation
        // entry the D68 wiring waited on.
        assert_eq!(
            parse(&["--url".to_string(), "http://example.test/".to_string()]),
            Mode::Window {
                html: None,
                url: Some(Url::parse("http://example.test/").unwrap()),
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_unparseable_or_empty_url_values() {
        // Argument-level validation: the value must be a parseable URL
        // (the D65 model); scheme support stays the net stack's job (the
        // connector fail-closes non-http/https schemes at fetch time).
        assert_eq!(
            parse(&["--url".to_string(), "not a url".to_string()]),
            Mode::Usage
        );
        assert_eq!(parse(&["--url".to_string(), String::new()]), Mode::Usage);
    }

    #[test]
    fn should_reject_url_together_with_a_positional_page() {
        // Two document sources in one run are a usage error, in either
        // order.
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://example.test/".to_string(),
                "page.html".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "page.html".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_url() {
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://a.test/".to_string(),
                "--url".to_string(),
                "http://b.test/".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_url_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string(),
                "--scroll".to_string(),
                "100".to_string()
            ]),
            Mode::Window {
                html: None,
                url: Some(Url::parse("http://example.test/").unwrap()),
                exit_after: Some(Duration::from_millis(250)),
                scroll: 100.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_history_flag_in_window_mode() {
        // The history entry (leg 131, D138): `--history` opens the window
        // on the internal listing built from the D136 visit store — the
        // third document source, mutually exclusive with the other two.
        assert_eq!(
            parse(&["--history".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: true,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_history_together_with_the_other_document_sources() {
        // One document source per run: the history listing is mutually
        // exclusive with the positional page and `--url`, in either order.
        assert_eq!(
            parse(&["--history".to_string(), "page.html".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["page.html".to_string(), "--history".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--history".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://example.test/".to_string(),
                "--history".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_history() {
        assert_eq!(
            parse(&["--history".to_string(), "--history".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_bookmarks_flag_in_window_mode() {
        // The bookmark entry (leg 133, D140): `--bookmarks` opens the window
        // on the internal listing built from the D139 bookmark store — the
        // fourth document source, mutually exclusive with the other three.
        assert_eq!(
            parse(&["--bookmarks".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: true,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_bookmarks_together_with_the_other_document_sources() {
        // One document source per run: the bookmark listing is mutually
        // exclusive with the positional page, `--url`, and `--history`, in
        // either order.
        assert_eq!(
            parse(&["--bookmarks".to_string(), "page.html".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["page.html".to_string(), "--bookmarks".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--bookmarks".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://example.test/".to_string(),
                "--bookmarks".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--bookmarks".to_string(), "--history".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--history".to_string(), "--bookmarks".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_bookmarks() {
        assert_eq!(
            parse(&["--bookmarks".to_string(), "--bookmarks".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_bookmarks_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "--bookmarks".to_string(),
                "--scroll".to_string(),
                "100".to_string()
            ]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 100.0,
                history: false,
                bookmarks: true,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_history_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "--history".to_string(),
                "--scroll".to_string(),
                "100".to_string()
            ]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 100.0,
                history: true,
                bookmarks: false,
                downloads: false,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_downloads_flag_in_window_mode() {
        // The download shelf entry (leg 136, D143): `--downloads` opens
        // the window on the internal shelf built from the D142 download
        // store — the fifth document source, mutually exclusive with the
        // other four.
        assert_eq!(
            parse(&["--downloads".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: true,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_downloads_together_with_the_other_document_sources() {
        // One document source per run: the download shelf is mutually
        // exclusive with the positional page, `--url`, `--history`, and
        // `--bookmarks`, in either order.
        assert_eq!(
            parse(&["--downloads".to_string(), "page.html".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["page.html".to_string(), "--downloads".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--downloads".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://example.test/".to_string(),
                "--downloads".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--downloads".to_string(), "--history".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--history".to_string(), "--downloads".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--downloads".to_string(), "--bookmarks".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--bookmarks".to_string(), "--downloads".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_downloads() {
        assert_eq!(
            parse(&["--downloads".to_string(), "--downloads".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_downloads_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "--downloads".to_string(),
                "--scroll".to_string(),
                "100".to_string()
            ]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 100.0,
                history: false,
                bookmarks: false,
                downloads: true,
                settings: false,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_accept_settings() {
        // The settings entry (leg 152, D160): `--settings` opens the
        // window on the internal settings page built from the D160
        // settings store — the sixth document source, mutually exclusive
        // with the other five.
        assert_eq!(
            parse(&["--settings".to_string()]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: None,
                scroll: 0.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: true,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
        );
    }

    #[test]
    fn should_reject_settings_together_with_the_other_document_sources() {
        // One document source per run: the settings page is mutually
        // exclusive with the positional page, `--url`, `--history`,
        // `--bookmarks`, and `--downloads`, in either order.
        assert_eq!(
            parse(&["--settings".to_string(), "page.html".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["page.html".to_string(), "--settings".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--settings".to_string(),
                "--url".to_string(),
                "http://example.test/".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--url".to_string(),
                "http://example.test/".to_string(),
                "--settings".to_string()
            ]),
            Mode::Usage
        );
        assert_eq!(
            parse(&["--settings".to_string(), "--history".to_string()]),
            Mode::Usage
        );
        assert_eq!(
            parse(&[
                "--settings".to_string(),
                "--bookmarks".to_string(),
                "--downloads".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_duplicate_settings() {
        assert_eq!(
            parse(&["--settings".to_string(), "--settings".to_string()]),
            Mode::Usage
        );
    }

    #[test]
    fn should_accept_settings_with_the_other_window_options() {
        assert_eq!(
            parse(&[
                "--exit-after".to_string(),
                "250".to_string(),
                "--settings".to_string(),
                "--scroll".to_string(),
                "100".to_string()
            ]),
            Mode::Window {
                html: None,
                url: None,
                exit_after: Some(Duration::from_millis(250)),
                scroll: 100.0,
                history: false,
                bookmarks: false,
                downloads: false,
                settings: true,
                control: None,
                control_stdio: false,
                control_http: None,
                webdriver: None,
            }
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

    #[test]
    fn should_accept_wpt_run_mode_with_an_explicit_budget() {
        assert_eq!(
            parse(&[
                "--wpt-run".to_string(),
                "http://127.0.0.1:8000/html/dom/a.html".to_string(),
                "--budget".to_string(),
                "1000".to_string()
            ]),
            Mode::WptRun {
                url: Url::parse("http://127.0.0.1:8000/html/dom/a.html")
                    .expect("the test url parses"),
                budget: Duration::from_millis(1000),
            }
        );
    }

    #[test]
    fn should_default_the_wpt_run_budget_to_the_harness_timeout_cover() {
        // The default covers the harness's normal 10 s timeout with
        // margin (the D131 measurement — 15 s).
        assert_eq!(
            parse(&[
                "--wpt-run".to_string(),
                "http://127.0.0.1:8000/a.html".to_string()
            ]),
            Mode::WptRun {
                url: Url::parse("http://127.0.0.1:8000/a.html").expect("the test url parses"),
                budget: super::wpt::WPT_DEFAULT_BUDGET,
            }
        );
    }

    #[test]
    fn should_reject_wpt_run_without_a_url() {
        assert_eq!(parse(&["--wpt-run".to_string()]), Mode::Usage);
    }

    #[test]
    fn should_reject_an_unparseable_wpt_run_url() {
        assert_eq!(
            parse(&[
                "--wpt-run".to_string(),
                "not a url".to_string(),
                "--budget".to_string(),
                "1000".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_a_zero_wpt_budget() {
        assert_eq!(
            parse(&[
                "--wpt-run".to_string(),
                "http://127.0.0.1:8000/a.html".to_string(),
                "--budget".to_string(),
                "0".to_string()
            ]),
            Mode::Usage
        );
    }

    #[test]
    fn should_reject_a_duplicate_wpt_budget() {
        assert_eq!(
            parse(&[
                "--wpt-run".to_string(),
                "http://127.0.0.1:8000/a.html".to_string(),
                "--budget".to_string(),
                "1000".to_string(),
                "--budget".to_string(),
                "2000".to_string()
            ]),
            Mode::Usage
        );
    }
}
