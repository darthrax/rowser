//! Boundary tests for the line-breaking seam ([`rowser_text::layout_lines`])
//! and the bidi segmentation seam ([`rowser_text::bidi_runs`]).
//!
//! The hermetic assertions run against the committed deterministic fixture
//! (compile-time embed; no runtime IO). System-font assertions skip honestly
//! on hosts without installed fonts, like the other boundary tests.

use rowser_text::{FontSystem, TextDirection, layout_lines};

/// The committed deterministic test font (see
/// `fixtures/fonts/generate_test_font.py`).
const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

#[test]
fn should_layout_a_paragraph_through_a_registered_font() {
    // The FontSystem → face_data → layout path: register the fixture, pull
    // its bytes + face index out of the system, and lay out a paragraph.
    let mut system = FontSystem::new();
    assert_eq!(system.register_font_data(TEST_FONT.to_vec()), 1);
    let (face, _) = system
        .face_descriptors()
        .into_iter()
        .next()
        .expect("registered fixture must yield one face");
    let (font_data, face_index) = system
        .face_data(face)
        .expect("registered fixture face must expose its data");

    let paragraph = layout_lines(
        &font_data,
        face_index,
        "ABC ä ABC",
        TextDirection::LeftToRight,
        50.0,
        140.0,
    )
    .expect("fixture font must lay out");
    // Same pinned semantics as the unit tests: "ABC ä" (132.5) then "ABC".
    assert_eq!(paragraph.lines.len(), 2);
    assert_eq!(paragraph.lines[0].width_px, 132.5);
    assert_eq!(paragraph.lines[1].width_px, 90.0);
}

#[test]
fn should_segment_mixed_direction_text_segmentally() {
    // bidi_runs is pure (no font): the seam contract holds end-to-end —
    // runs cover the text exactly once and slice cleanly.
    let text = "abc שלום abc";
    let runs = rowser_text::bidi_runs(text, TextDirection::LeftToRight);
    assert_eq!(runs.len(), 3);
    // The first space (between L and R strongs) takes the base (LTR) and
    // merges with "abc"; the second space merges with the trailing "abc".
    assert_eq!(&text[runs[0].start..runs[0].end], "abc ");
    assert_eq!(&text[runs[1].start..runs[1].end], "שלום");
    assert_eq!(&text[runs[2].start..runs[2].end], " abc");
    assert_eq!(runs[2].end, text.len());
}

#[test]
fn should_keep_line_invariants_for_system_fonts_when_present() {
    let mut system = FontSystem::new();
    system.load_system_fonts();
    if system.is_empty() {
        // No system fonts on this host: the hermetic tests above cover the
        // contract; nothing else to assert.
        return;
    }
    let (face, _) = system
        .face_descriptors()
        .into_iter()
        .next()
        .expect("non-empty system has at least one face");
    let (font_data, face_index) = system
        .face_data(face)
        .expect("a registered face must expose its data");

    let paragraph = layout_lines(
        &font_data,
        face_index,
        "hello world hello world hello world",
        TextDirection::LeftToRight,
        16.0,
        100.0,
    )
    .expect("a usable system face must lay out");
    // Host fonts vary; assert the invariants the seam guarantees instead.
    assert!(
        !paragraph.lines.is_empty(),
        "text with words must produce at least one line"
    );
    assert!(
        paragraph.line_height_px > 0.0 && paragraph.line_height_px.is_finite(),
        "line height must be positive and finite, got {}",
        paragraph.line_height_px
    );
    for (i, line) in paragraph.lines.iter().enumerate() {
        assert!(
            line.width_px.is_finite() && line.width_px >= 0.0,
            "line {i} width must be finite and non-negative, got {}",
            line.width_px
        );
        assert!(
            !line.glyphs.is_empty(),
            "line {i} of word-bearing text must place glyphs"
        );
        // LTR base: the first glyph of every line sits at the line box's
        // left edge (start-aligned placement).
        assert_eq!(
            line.glyphs[0].x_px, 0.0,
            "line {i} must start at the line box's left edge"
        );
        // Advances accumulate monotonically within a line (single-run LTR
        // text): each glyph's pen x is at least the previous one's.
        for pair in line.glyphs.windows(2) {
            assert!(
                pair[1].x_px >= pair[0].x_px,
                "line {i} pens must not move backwards: {:?} after {:?}",
                pair[1].x_px,
                pair[0].x_px
            );
        }
    }
}
