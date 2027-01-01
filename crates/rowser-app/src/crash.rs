//! The crash-containment seam (leg 157 — docs/decisions.md D165 — the
//! Phase 4 crash-isolation item's v0 shape: per-tab fault containment).
//!
//! The v1 posture is a **single process** (the record's architecture —
//! one window, one event loop, one raster path; product principle 1's
//! "no process explosion for a single tab"). Crash isolation v0
//! therefore rides **fault containment**: the tab's work bodies (the
//! navigation commit + the background-tab build) run under
//! [`contain_tab_work`] — a panicking tab is captured at the seam, the
//! browser process survives, and the caller presents the crashed-tab
//! shape (features.md C13's "crashed tab with reload"). True
//! process/thread isolation (features.md N14/N15 — P1 security) rides
//! the recorded refinements.
//!
//! [`PanicReport`] carries the captured panic's message for the
//! host-side log (the D151 two-report posture — the crashed-tab page
//! carries the generic reason only; the N15 "no PII" shape keeps the
//! detail off the page).

use std::any::Any;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The message of a captured panic (leg 157, D165).
///
/// The payload extraction: the `&str`/`String` panic payloads ride as
/// given; a non-string payload (or a panic without one) rides the
/// generic message. The report stays host-side (the D151 posture — the
/// crashed-tab page carries the generic reason only; the page never
/// rides the detail).
#[derive(Debug, PartialEq)]
pub(crate) struct PanicReport(String);

impl PanicReport {
    /// The captured panic's message.
    pub(crate) fn message(&self) -> &str {
        &self.0
    }

    /// Extracts the message from a panic payload (the std shape — the
    /// `&str`/`String` payloads ride as given; everything else rides the
    /// generic message).
    fn from_panic(payload: Box<dyn Any + Send>) -> Self {
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "the panic carried no message".to_owned());
        PanicReport(message)
    }
}

impl fmt::Display for PanicReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Runs one tab's work body under panic containment (leg 157, D165): a
/// panicking body is captured — the `Err` arm rides the report, the
/// caller presents the crashed-tab shape (the active tab's commit) or
/// keeps the strip put (the background build — the D163 posture). The
/// browser process survives the captured panic (the fault-containment
/// shape — the single-process v1 posture; process isolation rides the
/// recorded refinements).
///
/// The work body owns its mutations: a panic mid-mutation leaves the
/// window state half-built, and the crashed-tab presentation's reset
/// shape (the D151 posture) replaces every navigation-shape field — the
/// half-built state never presents.
pub(crate) fn contain_tab_work<T>(work: impl FnOnce() -> T) -> Result<T, PanicReport> {
    catch_unwind(AssertUnwindSafe(work)).map_err(PanicReport::from_panic)
}

#[cfg(test)]
mod tests {
    use super::{PanicReport, contain_tab_work};

    #[test]
    fn should_pass_the_work_result_through_when_the_work_succeeds() {
        let outcome = contain_tab_work(|| 40 + 2);
        assert_eq!(outcome, Ok(42), "the Ok arm rides the work's result");
    }

    #[test]
    fn should_carry_a_str_panic_payload_as_the_report_message() {
        let outcome = contain_tab_work(|| panic!("the boom"));
        let report: PanicReport = outcome.expect_err("the panic must be captured");
        assert_eq!(
            report.message(),
            "the boom",
            "the &str payload rides as given"
        );
    }

    #[test]
    fn should_carry_an_owned_string_panic_payload_as_the_report_message() {
        let message = String::from("the owned boom");
        let outcome = contain_tab_work(move || panic!("{message}"));
        let report = outcome.expect_err("the panic must be captured");
        assert_eq!(
            report.message(),
            "the owned boom",
            "the String payload rides as given"
        );
    }

    #[test]
    fn should_ride_a_generic_message_for_a_messageless_panic_payload() {
        // `panic_any` rides a non-string payload (the i32 shape) — the
        // extraction falls back to the generic message.
        let outcome = contain_tab_work::<()>(|| std::panic::panic_any(42));
        let report = outcome.expect_err("the panic must be captured");
        assert_eq!(
            report.message(),
            "the panic carried no message",
            "the non-string payload rides the generic message"
        );
    }

    #[test]
    fn should_keep_the_browser_alive_across_a_captured_panic() {
        // The containment shape: the process survives the captured
        // panic — the next work rides (the D165 fault-containment
        // posture: a panicking tab never takes the browser down).
        let first = contain_tab_work(|| panic!("the first tab crash"));
        assert!(first.is_err(), "the first work's panic is captured");
        let second = contain_tab_work(|| "the second tab's work");
        assert_eq!(
            second,
            Ok("the second tab's work"),
            "the next work rides after the capture"
        );
    }
}
