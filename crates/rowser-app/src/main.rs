//! Browser binary entry point.
//!
//! Phase 0 scope: a headless-safe smoke entry (`--smoke`) that the repo gate
//! can run without a display, plus `--version`. The winit event loop and
//! window arrive with the render-core phases (docs/from-scratch-plan.md §4).

use std::process::ExitCode;

/// Command-line mode selected by the arguments passed to the binary.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    /// Print a smoke-ok line and exit successfully (gate smoke check).
    Smoke,
    /// Print the binary version and exit successfully.
    Version,
    /// Print usage to stderr and exit with a usage error code.
    Usage,
}

/// Map CLI arguments to a [`Mode`]; anything unrecognized falls back to usage.
fn parse(args: &[String]) -> Mode {
    match args {
        [one] if one == "--smoke" => Mode::Smoke,
        [one] if one == "--version" => Mode::Version,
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
        Mode::Usage => {
            eprintln!("usage: rowser-app [--smoke | --version]");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, parse};

    #[test]
    fn should_accept_smoke_flag() {
        assert_eq!(parse(&["--smoke".to_string()]), Mode::Smoke);
    }

    #[test]
    fn should_accept_version_flag() {
        assert_eq!(parse(&["--version".to_string()]), Mode::Version);
    }

    #[test]
    fn should_report_usage_when_no_arguments() {
        assert_eq!(parse(&[]), Mode::Usage);
    }

    #[test]
    fn should_report_usage_for_unknown_flag() {
        assert_eq!(parse(&["--nope".to_string()]), Mode::Usage);
        assert_eq!(
            parse(&["extra".to_string(), "args".to_string()]),
            Mode::Usage
        );
    }
}
