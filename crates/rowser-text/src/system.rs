//! Font discovery and the [`FontSystem`] query entry point.
//!
//! Discovery is delegated to the Tier-A `fontdb` crate (docs/decisions.md D2,
//! D6, D27): system font directories are scanned by `fontdb`'s
//! `load_system_fonts` (platform-specific; on Linux it prefers the fontconfig
//! cache and falls back to known font directories), and arbitrary font bytes
//! can be registered for the future `@font-face` path. The matching policy
//! itself lives in [`crate::matching`] and is our code (Tier C).

use std::fmt;

use fontdb::Database;

use crate::matching::{FaceDescriptor, FontRequest, select};
use crate::metrics::{FontMetrics, font_metrics};

/// Opaque handle to one face inside a [`FontSystem`].
///
/// Wraps the `fontdb` face id so engine code never depends on `fontdb` types
/// directly. Handles are only meaningful for the [`FontSystem`] that produced
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceId(fontdb::ID);

impl FaceId {
    fn new(id: fontdb::ID) -> Self {
        Self(id)
    }
}

impl fmt::Display for FaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "face#{}", self.0)
    }
}

/// The result of a successful font match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontMatch {
    /// Handle of the winning face.
    pub face: FaceId,
    /// The winning face's primary (first) family name.
    pub family: String,
    /// The winning face's weight.
    pub weight: fontdb::Weight,
    /// The winning face's style.
    pub style: fontdb::Style,
}

/// A collection of font faces plus the CSS-like matching policy.
///
/// # Example
///
/// ```
/// use rowser_text::{FontRequest, FontSystem};
/// let mut system = FontSystem::new();
/// system.load_system_fonts();
/// // No faces are guaranteed on a bare system; the query must simply be safe.
/// let families = ["Serif"];
/// let _matched = system.select(&FontRequest::new(&families));
/// ```
#[derive(Clone, Debug, Default)]
pub struct FontSystem {
    db: Database,
}

impl FontSystem {
    /// Creates an empty font system (no faces).
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans the platform's system font locations into this system.
    ///
    /// Delegates to `fontdb::Database::load_system_fonts`; malformed or
    /// unnamed fonts are skipped silently by `fontdb`. Fonts outside the
    /// scanned locations must be registered with
    /// [`FontSystem::register_font_data`].
    pub fn load_system_fonts(&mut self) {
        self.db.load_system_fonts();
    }

    /// Registers raw font bytes (TTF/OTF, possibly a collection).
    ///
    /// Returns the number of faces added (0 when the data is malformed or
    /// contains no named face). This is the future `@font-face` ingest path.
    pub fn register_font_data(&mut self, data: Vec<u8>) -> usize {
        let before = self.db.len();
        self.db.load_font_data(data);
        self.db.len() - before
    }

    /// Returns the number of registered faces.
    pub fn face_count(&self) -> usize {
        self.db.len()
    }

    /// Returns `true` when no faces are registered.
    pub fn is_empty(&self) -> bool {
        self.db.is_empty()
    }

    /// Snapshots every registered face as `(FaceId, FaceDescriptor)` pairs in
    /// registration order.
    ///
    /// v0 API: allocates one `Vec` of owned family names per face. Callers
    /// that query repeatedly should cache the snapshot.
    pub fn face_descriptors(&self) -> Vec<(FaceId, FaceDescriptor)> {
        let (ids, faces) = self.snapshot();
        ids.into_iter().zip(faces).collect()
    }

    /// Runs the CSS-like matching policy ([`crate::matching::select`]) over
    /// the registered faces and returns the winning match, if any.
    pub fn select(&self, request: &FontRequest) -> Option<FontMatch> {
        let (ids, faces) = self.snapshot();
        let index = select(&faces, request)?;
        let matched = &faces[index];
        Some(FontMatch {
            face: ids[index],
            family: matched.family_names.first().cloned().unwrap_or_default(),
            weight: matched.weight,
            style: matched.style,
        })
    }

    /// Returns the raw font bytes backing `face` plus the face index within
    /// its (possibly multi-face) source file.
    ///
    /// This is the glyph-data seam for shaping ([`crate::shape`]) and, later,
    /// glyph rasterization: hand the result to [`crate::shape`] together with
    /// the face index. Allocates a copy of the font data per call; callers
    /// that shape repeatedly should cache it. Returns `None` when the face is
    /// unknown or its source can no longer be read.
    pub fn face_data(&self, face: FaceId) -> Option<(Vec<u8>, u32)> {
        self.db
            .with_face_data(face.0, |data, face_index| (data.to_vec(), face_index))
    }

    /// Returns the font metrics of `face` in font units (D30), or `None`
    /// when the face is unknown to this system, its source can no longer be
    /// read, or its metrics are unusable.
    ///
    /// Delegates to [`crate::font_metrics`] over [`FontSystem::face_data`];
    /// layout uses it to convert font-unit advances to pixels (D28) and to
    /// size line boxes.
    pub fn face_metrics(&self, face: FaceId) -> Option<FontMetrics> {
        let (data, face_index) = self.face_data(face)?;
        font_metrics(&data, face_index).ok()
    }

    /// Single-pass snapshot of `(ids, descriptors)` in registration order.
    fn snapshot(&self) -> (Vec<FaceId>, Vec<FaceDescriptor>) {
        let mut ids = Vec::with_capacity(self.db.len());
        let faces = self
            .db
            .faces()
            .map(|info| {
                ids.push(FaceId::new(info.id));
                FaceDescriptor {
                    family_names: info.families.iter().map(|(name, _)| name.clone()).collect(),
                    weight: info.weight,
                    style: info.style,
                    stretch: info.stretch,
                }
            })
            .collect();
        (ids, faces)
    }
}
