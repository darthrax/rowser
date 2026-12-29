//! Boundary tests for the font-metrics seam ([`rowser_text::font_metrics`]
//! and [`FontSystem::face_metrics`]).
//!
//! The hermetic assertions run against the committed deterministic fixture
//! (compile-time embed; no runtime IO). System-font assertions skip honestly
//! on hosts without installed fonts, like the other boundary tests.

use rowser_text::{FontMetrics, FontSystem};

/// The committed deterministic test font (see
/// `fixtures/fonts/generate_test_font.py`).
const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

/// The metrics the fixture generator declares (unitsPerEm 1000; hhea
/// ascender 800 / descender -200 / lineGap 0).
const FIXTURE_METRICS: FontMetrics = FontMetrics {
    units_per_em: 1000.0,
    ascent: 800.0,
    descent: -200.0,
    line_gap: 0.0,
};

#[test]
fn should_report_metrics_for_a_registered_font() {
    let mut system = FontSystem::new();
    assert_eq!(system.register_font_data(TEST_FONT.to_vec()), 1);
    let (face, _) = system
        .face_descriptors()
        .into_iter()
        .next()
        .expect("registered fixture must yield one face");
    assert_eq!(system.face_metrics(face), Some(FIXTURE_METRICS));
}

#[test]
fn should_return_none_when_the_face_is_unknown_to_the_system() {
    // FaceId handles are only meaningful for the FontSystem that produced
    // them (D27): a face of one system queried against another must fail
    // safely with None, not panic.
    let mut owner = FontSystem::new();
    assert_eq!(owner.register_font_data(TEST_FONT.to_vec()), 1);
    let (face, _) = owner
        .face_descriptors()
        .into_iter()
        .next()
        .expect("registered fixture must yield one face");

    // A different (empty) system must not resolve the borrowed handle.
    let empty = FontSystem::new();
    assert_eq!(empty.face_metrics(face), None);
    // Sanity: the owner still resolves its own face.
    assert_eq!(owner.face_metrics(face), Some(FIXTURE_METRICS));
}

#[test]
fn should_report_usable_metrics_for_system_fonts_when_present() {
    let mut system = FontSystem::new();
    system.load_system_fonts();
    if system.is_empty() {
        // No system fonts on this host: the empty path is covered by
        // `should_return_none_when_the_face_is_unknown_to_the_system`;
        // nothing else to assert.
        return;
    }
    let (face, _) = system
        .face_descriptors()
        .into_iter()
        .next()
        .expect("non-empty system has at least one face");
    let metrics: FontMetrics = system
        .face_metrics(face)
        .expect("a registered face must report metrics");
    // Host fonts vary; assert the invariants the seam guarantees instead.
    assert!(
        metrics.units_per_em > 0.0 && metrics.units_per_em.is_finite(),
        "units_per_em must be positive and finite, got {}",
        metrics.units_per_em
    );
    assert!(
        metrics.ascent.is_finite() && metrics.descent.is_finite() && metrics.line_gap.is_finite(),
        "vertical metrics must be finite: {metrics:?}"
    );
}
