//! The WPT run-half verdict machinery (leg 128): the pure classification
//! of the `#summary` text the verdict probe reads — the measurement
//! core the `scripts/wpt.sh run` orchestrator aggregates.
//!
//! The D131-recorded run-half design's Rust half: the headless runner
//! (`crate::window::run_wpt`) loads the test page through the real
//! page-load chain, drives the bounded tick loop, and probes
//! `#summary`'s textContent over the realm seam; this module classifies
//! that text into the verdict the orchestrator aggregates.
//!
//! The classification rides the measured `resources/testharness.js`
//! output shape at the pin (`52f566c6…` — `show_results` renders
//! "Harness status: " + the status word, then "Found N tests", then the
//! per-status counts; `TestsStatus.formats` = OK/Error/Timeout/
//! "Optional Feature Unsupported"; `Test.status_formats` = Pass/Fail/
//! Timeout/"Not Run"/"Optional Feature Unsupported"). The recorded
//! mapping: the harness status decides the top-level verdict (its
//! Timeout/Error map directly; "Optional Feature Unsupported" fails —
//! the test declared the feature absent in our engine); otherwise the
//! per-test counts decide (any Fail/"Not Run"/"Optional Feature
//! Unsupported" count fails the test; a lone Timeout count maps to
//! Timeout; only an all-Pass summary passes). The `.ini` metadata
//! filtering (expected-failure curation) stays a recorded refinement —
//! the v0 rate is the raw measurement.

use std::time::Duration;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_classify_an_all_pass_summary_as_pass() {
        // The leg-127 probe's measured PASS shape: the summary's
        // concatenated textContent carries the status + the counts.
        let text = "SummaryHarness status: OKFound 1 tests1 Pass";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Pass));
    }

    #[test]
    fn should_classify_a_summary_with_a_fail_count_as_fail() {
        let text = "SummaryHarness status: OKFound 1 tests1 Pass1 Fail";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_classify_a_summary_with_a_lone_timeout_count_as_timeout() {
        // A test-level timeout with the harness status OK: the
        // Timeout count (with no Fail-family count) maps to Timeout —
        // the informative verdict for a hung test.
        let text = "SummaryHarness status: OKFound 1 tests1 Timeout";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Timeout));
    }

    #[test]
    fn should_classify_a_mixed_counts_summary_by_the_fail_precedence() {
        let text = "SummaryHarness status: OKFound 4 tests2 Pass1 Fail1 Timeout";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_classify_a_harness_timeout_status_as_timeout() {
        let text = "SummaryHarness status: TimeoutFound 3 tests";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Timeout));
    }

    #[test]
    fn should_classify_a_harness_error_status_as_error() {
        let text = "SummaryHarness status: ErrorFound 1 tests";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Error));
    }

    #[test]
    fn should_classify_an_optional_feature_unsupported_status_as_fail() {
        // The harness-level status (the test threw
        // OptionalFeatureUnsupportedError): the feature is absent in
        // our engine — the recorded mapping fails the test.
        let text = "SummaryHarness status: Optional Feature Unsupported";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_classify_an_optional_feature_unsupported_count_as_fail() {
        let text = "SummaryHarness status: OKFound 1 tests1 Optional Feature Unsupported";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_classify_a_not_run_count_as_fail() {
        let text = "SummaryHarness status: OKFound 2 tests1 Pass1 Not Run";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_read_a_multi_digit_count() {
        let text = "SummaryHarness status: OKFound 20 tests8 Pass12 Fail";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Fail));
    }

    #[test]
    fn should_ignore_a_zero_count() {
        // The harness renders only present statuses; a "0 Fail"
        // shape must not fail the test (the >0 gate).
        let text = "SummaryHarness status: OKFound 1 tests1 Pass0 Fail";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Pass));
    }

    #[test]
    fn should_not_count_the_status_line_word_as_a_test_count() {
        // "Harness status: Timeout" — the word after the status
        // marker rides the harness-status verdict, not a test count;
        // the OK status with a Timeout count is the test-level shape
        // (the lone-timeout test above covers the count read).
        let text = "SummaryHarness status: OKFound 1 tests1 Timeout";
        assert_eq!(classify_wpt_summary(text), Some(WptVerdict::Timeout));
    }

    #[test]
    fn should_read_no_verdict_while_the_summary_has_no_harness_status() {
        // The harness's in-flight output ("Running, N complete...")
        // rides #log, not #summary — but a summary-shaped text
        // without the status marker is not a verdict yet.
        let text = "SummaryRunning, 1 complete, 2 remain";
        assert_eq!(classify_wpt_summary(text), None);
    }

    #[test]
    fn should_read_no_verdict_from_empty_text() {
        assert_eq!(classify_wpt_summary(""), None);
    }

    #[test]
    fn should_read_no_verdict_from_an_unrecognized_harness_status() {
        // The status word set is closed (the harness formats); an
        // unrecognized word is a format drift — not classifiable.
        let text = "SummaryHarness status: Bogus";
        assert_eq!(classify_wpt_summary(text), None);
    }

    #[test]
    fn should_read_no_verdict_from_a_truncated_status_line() {
        assert_eq!(classify_wpt_summary("SummaryHarness status: "), None);
    }

    #[test]
    fn should_map_the_verdicts_to_their_orchestrator_tokens() {
        assert_eq!(WptVerdict::Pass.token(), "PASS");
        assert_eq!(WptVerdict::Fail.token(), "FAIL");
        assert_eq!(WptVerdict::Timeout.token(), "TIMEOUT");
        assert_eq!(WptVerdict::Error.token(), "ERROR");
    }
}
/// The WPT test verdict (leg 128): the four-way classification the
/// `scripts/wpt.sh run` orchestrator aggregates per test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WptVerdict {
    /// The harness ran every test and every one passed.
    Pass,
    /// The harness ran; at least one test failed, did not run, or
    /// declared an optional feature unsupported (the recorded v0
    /// mapping — the `.ini` expected-failure curation is a recorded
    /// refinement).
    Fail,
    /// The harness reported its own timeout, a lone test-level timeout
    /// count, or the run budget exhausted before any verdict rendered.
    Timeout,
    /// The harness reported an error.
    Error,
}

impl WptVerdict {
    /// The orchestrator's stdout token for the verdict.
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Timeout => "TIMEOUT",
            Self::Error => "ERROR",
        }
    }
}

/// The per-run outcome the headless runner returns (leg 128): the
/// verdict plus the `#summary` text the probe read (empty when the
/// probe never read a summary — the diagnostics the orchestrator
/// logs).
#[derive(Debug)]
pub(crate) struct WptRunOutcome {
    /// The classified verdict.
    pub verdict: WptVerdict,
    /// The `#summary` textContent the verdict probe read (diagnostics).
    pub summary: String,
}

/// The status marker the harness's `show_results` renders before the
/// status word (measured at the pin: `testharness.js`'s summary
/// template — the "Harness status: " text node + the status span).
const STATUS_MARKER: &str = "Harness status: ";

/// The per-test status words that fail the test when counted (the
/// recorded v0 mapping — see the module docstring; "Timeout" rides its
/// own precedence below).
const FAILING_STATUS_WORDS: [&str; 3] = ["Fail", "Not Run", "Optional Feature Unsupported"];

/// The bounded per-test budget default (leg 128): 15 s — the harness's
/// normal timeout is 10 s (the D131 measurement; the `meta timeout=long`
/// shape's 60 s stays a recorded refinement — the orchestrator's
/// `--budget` override rides it).
pub(crate) const WPT_DEFAULT_BUDGET: Duration = Duration::from_millis(15_000);

/// Classifies the `#summary` text the verdict probe read (leg 128):
/// `None` while the harness has not rendered a classifiable verdict
/// (no status marker, an unrecognized status word, or a truncated
/// status line — the runner keeps probing until its budget). The
/// recorded mapping (the module docstring carries the full shape):
/// the harness status decides the top-level verdict — its Timeout and
/// Error map directly, "Optional Feature Unsupported" fails; otherwise
/// the per-test counts decide — any Fail/"Not Run"/"Optional Feature
/// Unsupported" count fails the test, a lone Timeout count maps to
/// Timeout, only an all-Pass summary passes.
pub(crate) fn classify_wpt_summary(text: &str) -> Option<WptVerdict> {
    let after = text
        .find(STATUS_MARKER)
        .and_then(|at| text.get(at + STATUS_MARKER.len()..))?;
    // The harness status decides the top-level verdict.
    if after.starts_with("Timeout") {
        return Some(WptVerdict::Timeout);
    }
    if after.starts_with("Error") {
        return Some(WptVerdict::Error);
    }
    if after.starts_with("Optional Feature Unsupported") {
        return Some(WptVerdict::Fail);
    }
    if !after.starts_with("OK") {
        // The status word set is closed (the harness formats); an
        // unrecognized word is a format drift — not classifiable.
        return None;
    }
    // The harness status is OK: the per-test counts decide.
    for word in FAILING_STATUS_WORDS {
        if has_positive_count(text, word) {
            return Some(WptVerdict::Fail);
        }
    }
    if has_positive_count(text, "Timeout") {
        return Some(WptVerdict::Timeout);
    }
    Some(WptVerdict::Pass)
}

/// Whether the summary text carries a positive count of `word` (the
/// harness renders `"<count> <word>"` pairs for the present statuses):
/// the word's occurrence is scanned backwards over whitespace to a
/// digit run, which must parse above zero. The status line's own words
/// never count (the character before them is the marker's colon, never
/// a digit).
fn has_positive_count(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find(word) {
        let at = from + offset;
        let mut end = at;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start < end && text[start..end].parse::<u64>().is_ok_and(|count| count > 0) {
            return true;
        }
        from = at + word.len();
    }
    false
}
