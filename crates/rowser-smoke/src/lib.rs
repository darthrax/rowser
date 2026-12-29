//! Site-smoke harness core: pure logic for fixture enumeration, content
//! checks, result aggregation, and reporting. Process spawning lives in
//! the binary ([`main`](../main.rs)); unit tests stay free of IO/FS per
//! AGENTS.md.
//!
//! Two dimensions per fixture (docs/decisions.md D22, leg 19/D38):
//! the **lifecycle** (bounded spawn, clean exit — D22 v0) and the
//! **content** check (headless render to the D24 canvas, decode, and
//! evaluate the fixture's committed pixel expectations — [`checks`]).
//! The suite is local and network-free by construction.

pub mod checks;

use std::path::{Path, PathBuf};

/// One site-smoke fixture: a local HTML file plus its stable identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixture {
    /// Stable identifier, the file stem (e.g. `basic` for `basic.html`).
    pub id: String,
    /// Path of the fixture file, joined onto the suite directory.
    pub path: PathBuf,
}

/// Outcome of running one fixture through both harness dimensions
/// (lifecycle D22 + content D38): `ok` is true only when every dimension
/// passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureResult {
    /// Identifier of the fixture the result belongs to.
    pub id: String,
    /// Whether the fixture passed every dimension (bounded clean exit
    /// plus all content checks).
    pub ok: bool,
    /// Wall-clock milliseconds the app run took.
    pub elapsed_ms: u128,
    /// Human-readable failure detail; `None` when the fixture passed.
    pub detail: Option<String>,
}

/// Aggregate result over all fixtures in one harness run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Total number of fixtures run.
    pub total: usize,
    /// Number of fixtures that passed.
    pub passed: usize,
    /// Sum of per-fixture wall-clock milliseconds.
    pub elapsed_ms: u128,
}

/// Filter directory entry names to `*.html` fixtures, drop `_`-prefixed
/// working files, build [`Fixture`] values under `dir`, and sort by id.
pub fn enumerate(dir: &Path, names: &[String]) -> Vec<Fixture> {
    let mut fixtures: Vec<Fixture> = names
        .iter()
        .filter(|name| name.ends_with(".html"))
        .filter(|name| !name.starts_with('_'))
        .map(|name| Fixture {
            id: name.trim_end_matches(".html").to_string(),
            path: dir.join(name),
        })
        .collect();
    fixtures.sort_by(|a, b| a.id.cmp(&b.id));
    fixtures
}

/// Aggregate per-fixture results into a [`Summary`].
pub fn summarize(results: &[FixtureResult]) -> Summary {
    Summary {
        total: results.len(),
        passed: results.iter().filter(|result| result.ok).count(),
        elapsed_ms: results.iter().map(|result| result.elapsed_ms).sum(),
    }
}

/// Whether the run counts as passing: every fixture passed and the suite is
/// not empty (an empty suite is a harness misconfiguration, not a pass).
pub fn all_passed(summary: &Summary) -> bool {
    summary.total > 0 && summary.passed == summary.total
}

/// Render the human-readable report: one line per fixture (ordered by id),
/// then the aggregate line `site-smoke: <passed>/<total> (<elapsed>ms)`.
pub fn render_summary(summary: &Summary, results: &[FixtureResult]) -> String {
    let mut lines: Vec<String> = results
        .iter()
        .map(|result| {
            let status = if result.ok { "PASS" } else { "FAIL" };
            match &result.detail {
                Some(detail) => format!(
                    "{status} {id} ({elapsed}ms): {detail}",
                    id = result.id,
                    elapsed = result.elapsed_ms,
                    detail = detail
                ),
                None => format!(
                    "{status} {id} ({elapsed}ms)",
                    id = result.id,
                    elapsed = result.elapsed_ms
                ),
            }
        })
        .collect();
    lines.push(format!(
        "site-smoke: {passed}/{total} ({elapsed}ms)",
        passed = summary.passed,
        total = summary.total,
        elapsed = summary.elapsed_ms
    ));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn should_list_only_html_files_sorted_by_id() {
        let fixtures = enumerate(
            Path::new("fixtures/site-smoke"),
            &names(&["table.html", "basic.html", "notes.txt", "a.html"]),
        );
        let ids: Vec<&str> = fixtures.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["a", "basic", "table"]);
        assert_eq!(fixtures[0].path, Path::new("fixtures/site-smoke/a.html"));
    }

    #[test]
    fn should_skip_underscore_prefixed_working_files() {
        let fixtures = enumerate(Path::new("."), &names(&["_draft.html", "real.html"]));
        let ids: Vec<&str> = fixtures.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["real"]);
    }

    #[test]
    fn should_return_empty_when_no_html_fixtures() {
        let fixtures = enumerate(Path::new("."), &names(&["readme.md", "logo.png"]));
        assert!(fixtures.is_empty());
    }

    #[test]
    fn should_summarize_counts_and_elapsed() {
        let results = vec![
            FixtureResult {
                id: "a".into(),
                ok: true,
                elapsed_ms: 100,
                detail: None,
            },
            FixtureResult {
                id: "b".into(),
                ok: false,
                elapsed_ms: 50,
                detail: Some("exit status: 1".into()),
            },
        ];
        let summary = summarize(&results);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.passed, 1);
        assert_eq!(summary.elapsed_ms, 150);
    }

    #[test]
    fn should_treat_empty_suite_as_failure() {
        assert!(!all_passed(&Summary {
            total: 0,
            passed: 0,
            elapsed_ms: 0
        }));
    }

    #[test]
    fn should_pass_only_when_every_fixture_passed() {
        assert!(all_passed(&Summary {
            total: 3,
            passed: 3,
            elapsed_ms: 0
        }));
        assert!(!all_passed(&Summary {
            total: 3,
            passed: 2,
            elapsed_ms: 0
        }));
    }

    #[test]
    fn should_render_per_fixture_lines_and_aggregate() {
        let results = vec![
            FixtureResult {
                id: "a".into(),
                ok: true,
                elapsed_ms: 12,
                detail: None,
            },
            FixtureResult {
                id: "b".into(),
                ok: false,
                elapsed_ms: 7,
                detail: Some("signal: SIGSEGV".into()),
            },
        ];
        let summary = summarize(&results);
        let report = render_summary(&summary, &results);
        assert_eq!(
            report,
            "PASS a (12ms)\nFAIL b (7ms): signal: SIGSEGV\nsite-smoke: 1/2 (19ms)"
        );
    }

    #[test]
    fn should_render_failure_detail_when_present() {
        let results = vec![FixtureResult {
            id: "x".into(),
            ok: false,
            elapsed_ms: 3,
            detail: Some("spawn failed".into()),
        }];
        let summary = summarize(&results);
        let report = render_summary(&summary, &results);
        assert!(report.contains("FAIL x (3ms): spawn failed"), "{report}");
    }
}
