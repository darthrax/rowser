//! Boundary tests for shaping through the [`FontSystem`] discovery seam.
//!
//! These exercise the `face_data` delegation (fontdb bytes + collection face
//! index) and shaping over host fonts. Like the rest of `tests/`, they stay
//! honest on font-less hosts: system-dependent assertions skip rather than
//! fake, while the fixture-driven test is deterministic everywhere.

use rowser_text::{FontRequest, FontSystem, TextDirection, shape};

/// The committed deterministic shaping fixture (see
/// `fixtures/fonts/generate_test_font.py`).
const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

#[test]
fn should_shape_fixture_font_registered_through_font_system() {
    // The fixture must be valid fontdb data: registering it adds exactly one
    // named face, and `face_data` must hand back the shaping inputs.
    let mut system = FontSystem::new();
    assert_eq!(system.register_font_data(TEST_FONT.to_vec()), 1);

    let snapshot = system.face_descriptors();
    let (face_id, descriptor) = &snapshot[0];
    assert_eq!(descriptor.family_names, ["Rowser Test"]);

    let (bytes, face_index) = system
        .face_data(*face_id)
        .expect("registered face must expose its data");
    assert_eq!(bytes, TEST_FONT);
    assert_eq!(face_index, 0);

    let glyphs = shape(&bytes, face_index, "ABC", TextDirection::LeftToRight)
        .expect("registered fixture font must shape");
    assert_eq!(
        glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        glyphs.iter().map(|g| g.x_advance).collect::<Vec<_>>(),
        vec![500, 600, 700]
    );
}

#[test]
fn should_select_registered_fixture_family() {
    // Cross-check the discovery/matching seam against the shaping fixture:
    // the fixture's family must be selectable like any other registered face.
    let mut system = FontSystem::new();
    assert_eq!(system.register_font_data(TEST_FONT.to_vec()), 1);
    let families = ["rowser test"]; // case-insensitive per D27
    let matched = system
        .select(&FontRequest::new(&families))
        .expect("fixture family must match");
    assert_eq!(matched.family, "Rowser Test");
}

#[test]
fn should_shape_system_fonts_when_present() {
    let mut system = FontSystem::new();
    system.load_system_fonts();
    if system.is_empty() {
        // No system fonts on this host: the deterministic fixture tests above
        // already cover shaping; nothing else to assert.
        return;
    }

    let snapshot = system.face_descriptors();
    let (face_id, _) = &snapshot[0];
    let Some((bytes, face_index)) = system.face_data(*face_id) else {
        // Source unreadable (e.g. vanished file mapping): skip honestly.
        return;
    };

    // "Hello" is 5 ASCII bytes; LTR is a forward direction, so no reversal
    // happens and clusters must stay within [0, 4] and be monotone. Ligature-
    // safe: a font may merge glyphs, but clusters still map into the input
    // byte range.
    let glyphs = shape(&bytes, face_index, "Hello", TextDirection::LeftToRight)
        .expect("a registered system face must shape");
    assert!(!glyphs.is_empty());
    let clusters: Vec<u32> = glyphs.iter().map(|g| g.cluster).collect();
    assert!(
        clusters.windows(2).all(|w| w[0] <= w[1]),
        "clusters must be monotone: {clusters:?}"
    );
    assert!(
        clusters.iter().all(|&c| c < 5),
        "clusters must index into the 5-byte input: {clusters:?}"
    );
}
