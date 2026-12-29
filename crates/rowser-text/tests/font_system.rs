//! Boundary tests for [`FontSystem`] (fontdb adapter).
//!
//! These exercise the discovery/matching seam against real font data. They
//! must stay honest on machines without any installed fonts: system-dependent
//! assertions are skipped (reported as passing no-op branches) rather than
//! faked, and the empty-system path is asserted explicitly.

use rowser_text::{FontRequest, FontSystem};

#[test]
fn should_start_empty() {
    let system = FontSystem::new();
    assert!(system.is_empty());
    assert_eq!(system.face_count(), 0);
    assert!(system.face_descriptors().is_empty());
    let families = ["Anything"];
    assert!(system.select(&FontRequest::new(&families)).is_none());
}

#[test]
fn should_ignore_malformed_font_data() {
    let mut system = FontSystem::new();
    // Garbage bytes: fontdb skips unnamed/malformed fonts silently; the
    // ingest path must report 0 added faces and stay usable.
    assert_eq!(
        system.register_font_data(b"definitely not a font".to_vec()),
        0
    );
    assert!(system.is_empty());
    // Empty data likewise.
    assert_eq!(system.register_font_data(Vec::new()), 0);
}

#[test]
fn should_select_registered_family_case_insensitively() {
    // Build a system from whatever the host has; every branch must be safe.
    let mut system = FontSystem::new();
    system.load_system_fonts();

    if system.is_empty() {
        // No system fonts on this host: the empty path is already covered by
        // `should_start_empty`; nothing else to assert.
        return;
    }

    let snapshot = system.face_descriptors();
    let (_, descriptor) = snapshot
        .first()
        .expect("non-empty system has at least one face");
    assert_eq!(system.face_count(), snapshot.len());
    assert!(!descriptor.family_names.is_empty());

    // Mangle the case of the primary family name: CSS matching is
    // case-insensitive, so the query must still resolve to this face.
    let primary = &descriptor.family_names[0];
    let mangled: String = primary
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    assert_ne!(mangled, *primary, "test premise: name must change case");

    let families = [mangled.as_str()];
    let matched = system
        .select(&FontRequest::new(&families))
        .expect("registered family must match regardless of case");

    // The winner must be a face of the requested family (matched case-
    // insensitively); within a family the policy may pick any face by weight
    // ranking, so validate the invariant rather than a fixed face id.
    let winner = snapshot
        .iter()
        .find(|(id, _)| *id == matched.face)
        .expect("matched face must come from the snapshot");
    assert!(
        winner
            .1
            .family_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&mangled)),
        "winner {:?} must declare the requested family {:?}",
        winner.1.family_names,
        mangled
    );
    assert_eq!(matched.family, winner.1.family_names[0]);
    assert_eq!(matched.weight, winner.1.weight);
    assert_eq!(matched.style, winner.1.style);
}

#[test]
fn should_register_real_font_file_when_present() {
    // Positive ingest path: if any well-known font file exists on this host,
    // registering its bytes must add at least one face. Skipped honestly
    // otherwise (no font vendored as a test fixture yet — see D27).
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
    ];
    let Some(path) = candidates
        .iter()
        .map(std::path::Path::new)
        .find(|p| p.exists())
    else {
        return; // No known font file on this host.
    };
    let Ok(data) = std::fs::read(path) else {
        return;
    };

    let mut system = FontSystem::new();
    let added = system.register_font_data(data);
    assert!(added >= 1, "{path:?} must register at least one face");
    let snapshot = system.face_descriptors();
    assert_eq!(snapshot.len(), added);
    assert!(!snapshot[0].1.family_names.is_empty());
}
