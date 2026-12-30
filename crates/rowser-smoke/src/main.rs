//! Site-smoke harness binary: runs each local fixture slot through two
//! dimensions (leg 19, docs/decisions.md D38):
//!
//! 1. **Lifecycle** (D22): the app's bounded windowed run with the fixture
//!    as the page to present (leg 17/D36) — spawn, clean exit.
//! 2. **Content** (D38): a headless `--render` of the fixture to the D24
//!    gate canvas, decoded with the [`rowser_image`] stack and evaluated
//!    against the fixture's committed pixel expectations
//!    ([`rowser_smoke::checks`]) plus the baseline canvas-size check.
//!
//! A fixture passes only when both dimensions pass. Pure logic
//! (enumeration, checks, aggregation, reporting, argument parsing) lives
//! in [`rowser_smoke`] and this file's `parse_args`; the IO of spawning
//! app processes stays in [`main`]. Exit codes: 0 = every fixture
//! passed, 1 = harness misconfiguration or fixture failure, 2 = usage
//! error.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use rowser_smoke::{
    Fixture, FixtureResult, checks::canvas_error, checks::checks_for, checks::evaluate, enumerate,
    render_summary, summarize,
};

/// Harness run configuration after argument parsing.
#[derive(Debug, PartialEq, Eq)]
struct Settings {
    /// Directory holding the `*.html` fixture suite.
    fixtures_dir: PathBuf,
    /// Path to the `rowser-app` binary to exercise.
    app_bin: PathBuf,
    /// Per-fixture app lifetime bound in milliseconds (passed as
    /// `--exit-after` to the app).
    exit_after_ms: u64,
    /// List the discovered fixtures and exit without running them.
    list: bool,
}

/// Default per-fixture app lifetime bound (ms).
const DEFAULT_EXIT_AFTER_MS: u64 = 300;

/// Map CLI arguments to [`Settings`]; anything unrecognized is an error.
fn parse_args(args: &[String]) -> Result<Settings, String> {
    let mut settings = Settings {
        fixtures_dir: PathBuf::from("fixtures/site-smoke"),
        app_bin: PathBuf::from("target/debug/rowser-app"),
        exit_after_ms: DEFAULT_EXIT_AFTER_MS,
        list: false,
    };
    let mut seen = [false; 4]; // fixtures, app-bin, exit-after, list
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--fixtures" | "--app-bin" | "--exit-after" => {
                let slot = match args[index].as_str() {
                    "--fixtures" => 0,
                    "--app-bin" => 1,
                    _ => 2,
                };
                if seen[slot] {
                    return Err(format!("duplicated option: {}", args[index]));
                }
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {}", args[index]))?;
                match slot {
                    0 => settings.fixtures_dir = PathBuf::from(value),
                    1 => settings.app_bin = PathBuf::from(value),
                    _ => {
                        settings.exit_after_ms = value.parse::<u64>().map_err(|_| {
                            format!(
                                "invalid {} value: {value:?} (expected positive milliseconds)",
                                args[index]
                            )
                        })?;
                        if settings.exit_after_ms == 0 {
                            return Err("--exit-after must be greater than 0".to_string());
                        }
                    }
                }
                seen[slot] = true;
                index += 2;
            }
            "--list" => {
                if seen[3] {
                    return Err("duplicated option: --list".to_string());
                }
                settings.list = true;
                seen[3] = true;
                index += 1;
            }
            other => return Err(format!("unknown argument: {other:?}")),
        }
    }
    Ok(settings)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(settings) => run(&settings),
        Err(message) => {
            eprintln!("rowser-smoke: {message}");
            ExitCode::from(2)
        }
    }
}

/// Execute the harness against the configured suite. IO/process spawning
/// lives here; all decision logic is unit-tested in the lib.
fn run(settings: &Settings) -> ExitCode {
    let names: Vec<String> = match std::fs::read_dir(&settings.fixtures_dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(err) => {
            eprintln!(
                "rowser-smoke: cannot read fixture dir {}: {err}",
                settings.fixtures_dir.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let fixtures = enumerate(&settings.fixtures_dir, &names);
    if fixtures.is_empty() {
        eprintln!(
            "rowser-smoke: no *.html fixtures under {}",
            settings.fixtures_dir.display()
        );
        return ExitCode::FAILURE;
    }
    if settings.list {
        for fixture in &fixtures {
            println!("{} {}", fixture.id, fixture.path.display());
        }
        return ExitCode::SUCCESS;
    }
    if !settings.app_bin.is_file() {
        eprintln!(
            "rowser-smoke: app binary not found at {} (build the workspace first)",
            settings.app_bin.display()
        );
        return ExitCode::FAILURE;
    }

    let mut results: Vec<FixtureResult> = Vec::with_capacity(fixtures.len());
    // Transient render target for the content dimension: one pid-unique
    // file, overwritten per fixture, removed after the loop (best effort).
    let png_path =
        std::env::temp_dir().join(format!("rowser-smoke-content-{}.png", std::process::id()));
    for fixture in &fixtures {
        let started = Instant::now();
        // Both dimensions run even when the other fails: they are
        // independent observations of the same fixture.
        let lifecycle = run_lifecycle(&settings.app_bin, fixture, settings.exit_after_ms);
        let content = run_content_check(&settings.app_bin, fixture, &png_path);
        let elapsed_ms = started.elapsed().as_millis();
        let mut details: Vec<String> = Vec::new();
        details.extend(lifecycle.1);
        details.extend(content.1);
        results.push(FixtureResult {
            id: fixture.id.clone(),
            ok: lifecycle.0 && content.0,
            elapsed_ms,
            detail: if details.is_empty() {
                None
            } else {
                Some(details.join("; "))
            },
        });
    }
    // Best effort: a stale temp file is harmless, but keep the machine clean.
    let _ = std::fs::remove_file(&png_path);

    let summary = summarize(&results);
    println!("{}", render_summary(&summary, &results));
    if rowser_smoke::all_passed(&summary) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// One fixture's lifecycle dimension (D22): the bounded windowed run of
/// the app with the fixture as the page. Returns `(passed, detail)`.
fn run_lifecycle(app_bin: &Path, fixture: &Fixture, exit_after_ms: u64) -> (bool, Option<String>) {
    let outcome = Command::new(app_bin)
        .arg("--exit-after")
        .arg(exit_after_ms.to_string())
        .arg(&fixture.path)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    match outcome {
        Ok(status) if status.success() => (true, None),
        Ok(status) => (
            false,
            Some(match status.code() {
                Some(code) => format!("exit status: {code}"),
                None => "terminated by signal (no exit code)".to_string(),
            }),
        ),
        Err(err) => (false, Some(format!("spawn failed: {err}"))),
    }
}

/// One fixture's content dimension (D38): headless `--render` to
/// `png_path`, decode, baseline canvas check, then the fixture's
/// committed pixel expectations. The render's success chatter goes to
/// null (the report carries the verdict); its stderr stays inherited so
/// engine errors surface. Returns `(passed, detail)`.
fn run_content_check(app_bin: &Path, fixture: &Fixture, png_path: &Path) -> (bool, Option<String>) {
    let outcome = Command::new(app_bin)
        .arg("--render")
        .arg(&fixture.path)
        .arg(png_path)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status();
    match outcome {
        Ok(status) if status.success() => {}
        Ok(status) => {
            let code = match status.code() {
                Some(code) => code.to_string(),
                None => "signal".to_string(),
            };
            return (false, Some(format!("content: render exit status: {code}")));
        }
        Err(err) => return (false, Some(format!("content: render spawn failed: {err}"))),
    }
    let bytes = match std::fs::read(png_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            return (
                false,
                Some(format!("content: cannot read render output: {err}")),
            );
        }
    };
    let image = match rowser_image::decode(&bytes) {
        Ok(image) => image,
        Err(err) => return (false, Some(format!("content: PNG decode failed: {err}"))),
    };
    let mut failures: Vec<String> = Vec::new();
    if let Some(message) = canvas_error(&image) {
        failures.push(message);
    }
    failures.extend(evaluate(&image, checks_for(&fixture.id)));
    if failures.is_empty() {
        (true, None)
    } else {
        (false, Some(format!("content: {}", failures.join("; "))))
    }
}

#[cfg(test)]
mod tests {
    use super::{Settings, parse_args};
    use std::path::PathBuf;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn defaults() -> Settings {
        Settings {
            fixtures_dir: PathBuf::from("fixtures/site-smoke"),
            app_bin: PathBuf::from("target/debug/rowser-app"),
            exit_after_ms: 300,
            list: false,
        }
    }

    #[test]
    fn should_use_defaults_when_no_arguments() {
        assert_eq!(parse_args(&args(&[])), Ok(defaults()));
    }

    #[test]
    fn should_parse_all_options() {
        assert_eq!(
            parse_args(&args(&[
                "--fixtures",
                "my/fixtures",
                "--app-bin",
                "my/app",
                "--exit-after",
                "250",
                "--list",
            ])),
            Ok(Settings {
                fixtures_dir: PathBuf::from("my/fixtures"),
                app_bin: PathBuf::from("my/app"),
                exit_after_ms: 250,
                list: true,
            })
        );
    }

    #[test]
    fn should_reject_unknown_flag() {
        assert!(parse_args(&args(&["--nope"])).is_err());
    }

    #[test]
    fn should_reject_option_missing_value() {
        assert!(parse_args(&args(&["--fixtures"])).is_err());
        assert!(parse_args(&args(&["--exit-after"])).is_err());
    }

    #[test]
    fn should_reject_zero_or_non_numeric_exit_after() {
        assert!(parse_args(&args(&["--exit-after", "0"])).is_err());
        assert!(parse_args(&args(&["--exit-after", "abc"])).is_err());
        assert!(parse_args(&args(&["--exit-after", "-5"])).is_err());
    }

    #[test]
    fn should_reject_duplicated_option() {
        assert!(parse_args(&args(&["--exit-after", "1", "--exit-after", "2"])).is_err());
    }
}
