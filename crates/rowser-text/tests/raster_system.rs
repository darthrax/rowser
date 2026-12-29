//! Boundary tests for glyph rasterization through the [`FontSystem`]
//! discovery seam.
//!
//! These exercise the `face_data` delegation (fontdb bytes + collection face
//! index) feeding the rasterizer, and rasterization over host fonts. Like
//! the rest of `tests/`, they stay honest on font-less hosts:
//! system-dependent assertions skip rather than fake, while the
//! fixture-driven test is deterministic everywhere.

use rowser_text::{FontSystem, TextDirection, rasterize_glyph, shape};

/// The committed deterministic test font (see
/// `fixtures/fonts/generate_test_font.py`).
const TEST_FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

#[test]
fn should_rasterize_shaped_fixture_glyphs_through_font_system() {
    // The shaping output must feed the rasterizer seam directly: shape
    // through the registered fixture, rasterize each returned glyph id.
    let mut system = FontSystem::new();
    assert_eq!(system.register_font_data(TEST_FONT.to_vec()), 1);

    let snapshot = system.face_descriptors();
    let (face_id, _) = &snapshot[0];
    let (bytes, face_index) = system
        .face_data(*face_id)
        .expect("registered face must expose its data");

    let glyphs = shape(&bytes, face_index, "ABC", TextDirection::LeftToRight)
        .expect("registered fixture font must shape");
    assert_eq!(glyphs.len(), 3);

    let bitmaps: Vec<_> = glyphs
        .iter()
        .map(|g| {
            rasterize_glyph(&bytes, face_index, g.glyph_id, 16.0)
                .expect("shaped glyph id must rasterize")
        })
        .collect();
    // All three fixture glyphs share the rectangle outline (D29 fixture
    // design): non-empty, identical bitmaps at one size.
    for bitmap in &bitmaps {
        assert!(bitmap.width > 0 && bitmap.height > 0);
        assert_eq!(
            bitmap.coverage.len(),
            bitmap.width as usize * bitmap.height as usize
        );
    }
    assert_eq!(bitmaps[0], bitmaps[1]);
    assert_eq!(bitmaps[1], bitmaps[2]);

    // .notdef has no outline: empty bitmap, not an error.
    let notdef = rasterize_glyph(&bytes, face_index, 0, 16.0)
        .expect(".notdef must rasterize to an empty bitmap");
    assert_eq!((notdef.width, notdef.height), (0, 0));
    assert!(notdef.coverage.is_empty());
}

#[test]
fn should_rasterize_system_font_glyphs_when_present() {
    let mut system = FontSystem::new();
    system.load_system_fonts();
    if system.is_empty() {
        // No system fonts on this host: the deterministic fixture tests
        // above already cover rasterization; nothing else to assert.
        return;
    }

    let snapshot = system.face_descriptors();
    let (face_id, _) = &snapshot[0];
    let Some((bytes, face_index)) = system.face_data(*face_id) else {
        // Source unreadable (e.g. vanished file mapping): skip honestly.
        return;
    };

    // Shape host-font text, then rasterize every shaped glyph id: the
    // boundary contract is that shaping output always rasterizes without
    // error (glyphs may legitimately be empty, e.g. spaces).
    let glyphs = shape(&bytes, face_index, "Ag", TextDirection::LeftToRight)
        .expect("a registered system face must shape");
    assert!(!glyphs.is_empty());
    for glyph in &glyphs {
        let bitmap = rasterize_glyph(&bytes, face_index, glyph.glyph_id, 16.0)
            .expect("shaped system glyph id must rasterize");
        assert_eq!(
            bitmap.coverage.len(),
            bitmap.width as usize * bitmap.height as usize,
            "coverage must match the bitmap dimensions"
        );
    }
    // At least one of 'A'/'g' carries ink in any real font.
    assert!(
        glyphs.iter().any(|g| {
            rasterize_glyph(&bytes, face_index, g.glyph_id, 16.0)
                .expect("shaped system glyph id must rasterize")
                .coverage
                .iter()
                .any(|&c| c > 0)
        }),
        "at least one glyph of 'Ag' must carry ink"
    );
}
