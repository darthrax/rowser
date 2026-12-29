//! Pure CSS-like font-matching policy (Tier C — our code, no IO).
//!
//! The policy is the v0 subset of CSS Fonts 4 §4 (font matching), chosen as
//! the simplest deterministic rules that pass the gate (docs/decisions.md
//! D27):
//!
//! 1. **Family priority:** families are tried in request order; the first
//!    family that yields a compatible face wins.
//! 2. **Family matching:** ASCII case-insensitive equality against any of the
//!    face's declared family names (CSS family names are case-insensitive;
//!    localized names are allowed, so any name may match).
//! 3. **Style compatibility (filter):** exact match, or `Italic`/`Oblique`
//!    group equivalence (`Normal` matches only `Normal`). A face whose style
//!    is incompatible does not make its family eligible.
//! 4. **Stretch (preference, not filter):** an exact stretch match is
//!    preferred when available; otherwise stretch is ignored.
//! 5. **Weight (ranking):** among the eligible faces, the smallest weight
//!    distance `|face − requested|` wins; ties resolve to the first face in
//!    input order (deterministic).
//!
//! Generic families (`serif`, `sans-serif`, …) and weight-keyword mapping
//! (`bold` → 700) belong to the CSS layer and are out of scope here.

use fontdb::{Stretch, Style, Weight};

/// A plain, owned view of one font face for matching.
///
/// Produced by [`crate::system::FontSystem`] from a discovered face; kept
/// separate from `fontdb::FaceInfo` so the matching policy stays IO-free and
/// unit-testable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceDescriptor {
    /// All family names the face declares (localized names included; the
    /// primary/English name comes first by `fontdb` convention).
    pub family_names: Vec<String>,
    /// The face's weight (100–900).
    pub weight: Weight,
    /// The face's style.
    pub style: Style,
    /// The face's stretch (width class).
    pub stretch: Stretch,
}

impl FaceDescriptor {
    /// Builds a descriptor from owned parts.
    pub fn new(family_names: Vec<String>, weight: Weight, style: Style, stretch: Stretch) -> Self {
        Self {
            family_names,
            weight,
            style,
            stretch,
        }
    }

    /// Returns `true` when `requested` matches one of this face's family
    /// names, ASCII case-insensitively (CSS family-name semantics).
    pub fn matches_family(&self, requested: &str) -> bool {
        self.family_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(requested))
    }
}

/// A CSS-like font request: an ordered family list plus weight/style/stretch.
///
/// Family-name parsing (quotes, commas, generic keywords) is the CSS layer's
/// job; this struct consumes already-extracted names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontRequest<'a> {
    /// Family names in CSS priority order (first = highest priority).
    pub families: &'a [&'a str],
    /// Requested weight (100–900).
    pub weight: Weight,
    /// Requested style.
    pub style: Style,
    /// Requested stretch.
    pub stretch: Stretch,
}

impl<'a> FontRequest<'a> {
    /// Builds a request with `Weight::NORMAL`, `Style::Normal`,
    /// `Stretch::Normal` defaults.
    pub fn new(families: &'a [&'a str]) -> Self {
        Self {
            families,
            weight: Weight::NORMAL,
            style: Style::Normal,
            stretch: Stretch::Normal,
        }
    }
}

/// Returns `true` when `candidate` is style-compatible with `requested`
/// (exact match, or `Italic`/`Oblique` group equivalence).
fn style_compatible(requested: Style, candidate: Style) -> bool {
    if requested == candidate {
        return true;
    }
    // Italic and oblique faces are interchangeable for matching purposes.
    matches!(
        (requested, candidate),
        (Style::Italic, Style::Oblique) | (Style::Oblique, Style::Italic)
    )
}

/// Selects the best face from `candidates` (all belonging to one family,
/// already family/style filtered), ranked by weight distance with input-order
/// tie-breaks. Returns `None` only for an empty slice.
fn best_in_family(candidates: &[&FaceDescriptor], weight: Weight) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        // Smallest weight distance wins; `enumerate` + strict comparison
        // keeps the first face on ties (deterministic input order).
        .min_by(|&(_, a), &(_, b)| {
            a.weight
                .0
                .abs_diff(weight.0)
                .cmp(&b.weight.0.abs_diff(weight.0))
        })
        .map(|(index, _)| index)
}

/// Runs the full v0 matching policy over `faces` for `request`.
///
/// Returns the index into `faces` of the winning face, or `None` when no
/// family in the request yields a compatible face.
pub fn select(faces: &[FaceDescriptor], request: &FontRequest) -> Option<usize> {
    for family in request.families {
        // Eligible faces: family match + style compatibility.
        let eligible: Vec<usize> = faces
            .iter()
            .enumerate()
            .filter(|(_, face)| {
                face.matches_family(family) && style_compatible(request.style, face.style)
            })
            .map(|(index, _)| index)
            .collect();
        if eligible.is_empty() {
            continue;
        }

        // Stretch preference: exact match wins when available, otherwise
        // stretch is ignored (v0 rule, D27).
        let exact_stretch: Vec<usize> = eligible
            .iter()
            .copied()
            .filter(|&index| faces[index].stretch == request.stretch)
            .collect();
        let pool = if exact_stretch.is_empty() {
            eligible
        } else {
            exact_stretch
        };

        let candidates: Vec<&FaceDescriptor> = pool.iter().map(|&index| &faces[index]).collect();
        if let Some(offset) = best_in_family(&candidates, request.weight) {
            return Some(pool[offset]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(names: &[&str], weight: Weight, style: Style) -> FaceDescriptor {
        FaceDescriptor::new(
            names.iter().map(|&n| n.to_owned()).collect(),
            weight,
            style,
            Stretch::Normal,
        )
    }

    fn request<'a>(families: &'a [&'a str]) -> FontRequest<'a> {
        FontRequest::new(families)
    }

    #[test]
    fn should_match_family_case_insensitively() {
        let faces = vec![face(&["DejaVu Sans"], Weight::NORMAL, Style::Normal)];
        let families = ["dejavu sans"];
        assert_eq!(select(&faces, &request(&families)), Some(0));
    }

    #[test]
    fn should_match_any_localized_family_name() {
        let faces = vec![face(&["Arimo", "Noto Sans"], Weight::NORMAL, Style::Normal)];
        let families = ["noto sans"];
        assert_eq!(select(&faces, &request(&families)), Some(0));
    }

    #[test]
    fn should_prefer_exact_weight() {
        let faces = vec![
            face(&["Fam"], Weight(400), Style::Normal),
            face(&["Fam"], Weight(700), Style::Normal),
        ];
        let families = ["Fam"];
        let mut req = request(&families);
        req.weight = Weight(700);
        assert_eq!(select(&faces, &req), Some(1));
    }

    #[test]
    fn should_pick_nearest_weight_when_no_exact_match() {
        let faces = vec![
            face(&["Fam"], Weight(300), Style::Normal),
            face(&["Fam"], Weight(700), Style::Normal),
        ];
        let families = ["Fam"];
        let mut req = request(&families);
        req.weight = Weight(350); // |350-300| = 50 beats |350-700| = 350
        assert_eq!(select(&faces, &req), Some(0));
    }

    #[test]
    fn should_be_deterministic_on_weight_ties() {
        let faces = vec![
            face(&["Fam"], Weight(300), Style::Normal),
            face(&["Fam"], Weight(500), Style::Normal),
        ];
        let families = ["Fam"];
        let mut req = request(&families);
        req.weight = Weight(400); // equidistant from 300 and 500
        assert_eq!(select(&faces, &req), Some(0)); // first in input order
    }

    #[test]
    fn should_prefer_exact_style() {
        let faces = vec![
            face(&["Fam"], Weight::NORMAL, Style::Normal),
            face(&["Fam"], Weight::NORMAL, Style::Italic),
        ];
        let families = ["Fam"];
        let mut req = request(&families);
        req.style = Style::Italic;
        assert_eq!(select(&faces, &req), Some(1));
    }

    #[test]
    fn should_treat_italic_and_oblique_as_one_group() {
        let faces = vec![face(&["Fam"], Weight::NORMAL, Style::Oblique)];
        let families = ["Fam"];
        let mut req = request(&families);
        req.style = Style::Italic;
        assert_eq!(select(&faces, &req), Some(0));
    }

    #[test]
    fn should_skip_family_when_style_incompatible() {
        // "OnlyItalic" has no normal face, so a normal request must fall
        // through to the next family instead of using an italic face.
        let faces = vec![
            face(&["OnlyItalic"], Weight::NORMAL, Style::Italic),
            face(&["Fallback"], Weight::NORMAL, Style::Normal),
        ];
        let families = ["OnlyItalic", "Fallback"];
        assert_eq!(select(&faces, &request(&families)), Some(1));
    }

    #[test]
    fn should_try_families_in_priority_order() {
        let faces = vec![
            face(&["Second"], Weight::NORMAL, Style::Normal),
            face(&["First"], Weight::NORMAL, Style::Normal),
        ];
        let families = ["First", "Second"];
        assert_eq!(select(&faces, &request(&families)), Some(1));
    }

    #[test]
    fn should_fall_through_absent_family() {
        let faces = vec![face(&["Present"], Weight::NORMAL, Style::Normal)];
        let families = ["Absent", "Present"];
        assert_eq!(select(&faces, &request(&families)), Some(0));
    }

    #[test]
    fn should_prefer_exact_stretch() {
        let faces = vec![
            FaceDescriptor::new(
                vec!["Fam".to_owned()],
                Weight::NORMAL,
                Style::Normal,
                Stretch::Condensed,
            ),
            FaceDescriptor::new(
                vec!["Fam".to_owned()],
                Weight::NORMAL,
                Style::Normal,
                Stretch::Normal,
            ),
        ];
        let families = ["Fam"];
        let mut req = request(&families);
        req.stretch = Stretch::Condensed;
        assert_eq!(select(&faces, &req), Some(0));
    }

    #[test]
    fn should_ignore_stretch_when_no_exact_match() {
        let faces = vec![FaceDescriptor::new(
            vec!["Fam".to_owned()],
            Weight::NORMAL,
            Style::Normal,
            Stretch::Expanded,
        )];
        let families = ["Fam"];
        let req = request(&families); // stretch: Normal
        assert_eq!(select(&faces, &req), Some(0));
    }

    #[test]
    fn should_return_none_when_no_family_matches() {
        let faces = vec![face(&["Present"], Weight::NORMAL, Style::Normal)];
        let families = ["Absent"];
        assert_eq!(select(&faces, &request(&families)), None);
    }

    #[test]
    fn should_return_none_for_empty_family_list() {
        let faces = vec![face(&["Fam"], Weight::NORMAL, Style::Normal)];
        assert_eq!(select(&faces, &request(&[])), None);
    }
}
