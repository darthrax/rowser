//! Bidi run segmentation on top of the Unicode Bidirectional Algorithm
//! (UAX #9), v0 subset (docs/decisions.md D6, D28, D31).
//!
//! `rustybuzz`/HarfBuzz shapes text but runs **no UBA** (D28): mixed-direction
//! runs, embeddings, and neutrals are the engine's job. This module segments
//! text into directional runs so the shaping seam can shape each run with its
//! own direction (the shaper's whole-buffer reversal then produces visual
//! order within each run), and so line breaking can place the runs.
//!
//! # v0 subset semantics (pinned by D31)
//!
//! - **Character classes:** strong R (Hebrew, Arabic and variants, Syriac,
//!   Thaana, NKo — the common RTL script blocks, minus digit subranges),
//!   strong L (every other alphabetic character), and neutral (everything
//!   else: whitespace, punctuation, digits, symbols). Full UAX #9 character
//!   properties (EN/AN distinctions, bracket pairs, embedding levels) are
//!   tier-2 refinement; D6's floor is "basic RTL".
//! - **Digits inside RTL blocks** (Arabic-Indic, Extended Arabic-Indic, NKo)
//!   are neutral in v0: there is no EN/AN handling yet.
//! - **Neutral resolution:** a maximal neutral segment between two strong
//!   segments takes their direction when both agree, and the paragraph base
//!   direction otherwise; neutral segments at either text edge take the base
//!   direction. (Simplified UBA N1/N2 for a single embedding level.)
//! - **Merging:** adjacent segments whose resolved direction is equal merge
//!   into one run.
//! - **Vertical bases** (TopToBottom/BottomToTop) are out of v0 scope: the
//!   whole text is returned as one run in the requested direction.
//!   [`crate::layout_lines`] rejects vertical bases outright.
//! - Empty text produces no runs.

use crate::shaping::TextDirection;

/// One directional run of text: a half-open byte range `[start, end)` into
/// the input string that is laid out in [`BidiRun::direction`].
///
/// Ranges are char-boundary safe (segmentation works on `char`s) and cover
/// the input text exactly once, in logical order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BidiRun {
    /// The run's layout direction. Only [`TextDirection::LeftToRight`] and
    /// [`TextDirection::RightToLeft`] occur for horizontal bases; vertical
    /// bases pass through unchanged (module docs).
    pub direction: TextDirection,
    /// First byte offset of the run (inclusive).
    pub start: usize,
    /// One past the last byte offset of the run (exclusive).
    pub end: usize,
}

/// Segments `text` into directional runs for `base_direction` (D31, v0
/// subset of UAX #9).
///
/// Runs are returned in **logical** order and cover `text` exactly once. For
/// horizontal bases, each run's shaping direction is its resolved direction:
/// shape the run slice with [`crate::shape`] using this direction and the
/// shaper's reversal yields visual order within the run. Empty text produces
/// an empty vector.
///
/// # Example
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let text = "abc שלום";
/// let runs = rowser_text::bidi_runs(text, rowser_text::TextDirection::LeftToRight);
/// assert_eq!(runs.len(), 2);
/// assert_eq!(runs[0].direction, rowser_text::TextDirection::LeftToRight);
/// assert_eq!(&text[runs[0].start..runs[0].end], "abc ");
/// assert_eq!(runs[1].direction, rowser_text::TextDirection::RightToLeft);
/// assert_eq!(&text[runs[1].start..runs[1].end], "שלום");
/// # Ok(())
/// # }
/// ```
pub fn bidi_runs(text: &str, base_direction: TextDirection) -> Vec<BidiRun> {
    if text.is_empty() {
        return Vec::new();
    }
    if !base_direction.is_horizontal() {
        // v0: vertical writing modes are not segmented (module docs).
        return vec![BidiRun {
            direction: base_direction,
            start: 0,
            end: text.len(),
        }];
    }

    // 1. Maximal same-class segments over chars; byte offsets are
    //    char-boundary safe because segmentation works on `char`s.
    let mut segments: Vec<(BidiClass, usize, usize)> = Vec::new();
    for (idx, ch) in text.char_indices() {
        let class = bidi_class(ch);
        match segments.last_mut() {
            Some(seg) if seg.0 == class => seg.2 = idx + ch.len_utf8(),
            _ => segments.push((class, idx, idx + ch.len_utf8())),
        }
    }

    // 2. Resolve each segment's direction. Neutral segments are maximal, so
    //    their neighbors are strong segments or text edges (module docs).
    let mut resolved: Vec<(TextDirection, usize, usize)> = Vec::with_capacity(segments.len());
    for (i, &(class, start, end)) in segments.iter().enumerate() {
        let direction = match class {
            BidiClass::StrongL => TextDirection::LeftToRight,
            BidiClass::StrongR => TextDirection::RightToLeft,
            BidiClass::Neutral => {
                let prev = i
                    .checked_sub(1)
                    .and_then(|j| strong_direction(segments[j].0));
                let next = segments.get(i + 1).and_then(|s| strong_direction(s.0));
                match (prev, next) {
                    (Some(d1), Some(d2)) if d1 == d2 => d1,
                    _ => base_direction,
                }
            }
        };
        resolved.push((direction, start, end));
    }

    // 3. Merge adjacent segments whose resolved direction is equal.
    let mut runs: Vec<BidiRun> = Vec::new();
    for (direction, start, end) in resolved {
        match runs.last_mut() {
            Some(run) if run.direction == direction => run.end = end,
            _ => runs.push(BidiRun {
                direction,
                start,
                end,
            }),
        }
    }
    runs
}

/// v0 character classification (module docs): strong R for the common RTL
/// script blocks, strong L for every other alphabetic character, neutral
/// for everything else.
fn bidi_class(ch: char) -> BidiClass {
    if is_strong_r(ch) {
        BidiClass::StrongR
    } else if ch.is_alphabetic() {
        BidiClass::StrongL
    } else {
        BidiClass::Neutral
    }
}

/// The direction of a strong class, or `None` for neutrals (used to resolve
/// neutral segments against their neighbors).
fn strong_direction(class: BidiClass) -> Option<TextDirection> {
    match class {
        BidiClass::StrongL => Some(TextDirection::LeftToRight),
        BidiClass::StrongR => Some(TextDirection::RightToLeft),
        BidiClass::Neutral => None,
    }
}

/// v0 strong-R test: the common RTL script blocks (Hebrew, Arabic and
/// variants, Syriac, Thaana, NKo), minus digit subranges (module docs).
fn is_strong_r(ch: char) -> bool {
    let c = u32::from(ch);
    // Digits inside RTL blocks are neutral in v0 (no EN/AN distinction).
    if matches!(c, 0x0660..=0x0669 | 0x06F0..=0x06F9 | 0x07C0..=0x07C9) {
        return false;
    }
    matches!(
        c,
        0x0590..=0x05FF // Hebrew
            | 0x0600..=0x06FF // Arabic
            | 0x0700..=0x074F // Syriac
            | 0x0750..=0x077F // Arabic Supplement
            | 0x0780..=0x07BF // Thaana
            | 0x07C0..=0x07FF // NKo
            | 0x0870..=0x089F // Arabic Extended-B
            | 0x08A0..=0x08FF // Arabic Extended-A
            | 0xFB50..=0xFBFD // Arabic Presentation Forms-A
            | 0xFE70..=0xFEFF // Arabic Presentation Forms-B
    )
}

/// v0 bidi character class (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BidiClass {
    StrongL,
    StrongR,
    Neutral,
}

#[cfg(test)]
mod tests {
    use super::*;

    const LTR: TextDirection = TextDirection::LeftToRight;
    const RTL: TextDirection = TextDirection::RightToLeft;

    /// Slices `text` back out of a run (byte ranges must be char-safe).
    fn run_text<'a>(text: &'a str, run: &BidiRun) -> &'a str {
        &text[run.start..run.end]
    }

    #[test]
    fn should_return_no_runs_for_empty_text() {
        assert_eq!(bidi_runs("", LTR), Vec::new());
        assert_eq!(bidi_runs("", RTL), Vec::new());
    }

    #[test]
    fn should_segment_pure_ltr_text_as_one_ltr_run() {
        let runs = bidi_runs("abc def", LTR);
        assert_eq!(
            runs,
            vec![BidiRun {
                direction: LTR,
                start: 0,
                end: 7
            }]
        );
    }

    #[test]
    fn should_segment_pure_rtl_text_as_one_rtl_run() {
        let text = "שלום";
        let runs = bidi_runs(text, LTR);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].direction, RTL);
        assert_eq!(run_text(text, &runs[0]), text);
    }

    #[test]
    fn should_merge_neutrals_between_same_direction_strong_text() {
        // '-' is neutral between two L strongs => L; the whole text is one
        // run (simplified UBA N1).
        let runs = bidi_runs("abc-def", LTR);
        assert_eq!(
            runs,
            vec![BidiRun {
                direction: LTR,
                start: 0,
                end: 7
            }]
        );
    }

    #[test]
    fn should_treat_digits_as_neutral() {
        // v0 has no EN/AN handling: digits are neutral. Trailing digits at
        // the edge take the base direction and merge with the L strong run.
        let runs = bidi_runs("abc 123", LTR);
        assert_eq!(
            runs,
            vec![BidiRun {
                direction: LTR,
                start: 0,
                end: 7
            }]
        );
    }

    #[test]
    fn should_split_mixed_direction_text_into_runs() {
        // Base LTR: the space between L and R strongs resolves to the base
        // (they disagree), so it merges with "abc"; the Hebrew stays R.
        let text = "abc שלום";
        let runs = bidi_runs(text, LTR);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].direction, LTR);
        assert_eq!(run_text(text, &runs[0]), "abc ");
        assert_eq!(runs[1].direction, RTL);
        assert_eq!(run_text(text, &runs[1]), "שלום");
        // Runs cover the text exactly once, in logical order.
        assert_eq!(runs[0].end, runs[1].start);
        assert_eq!(runs[1].end, text.len());
    }

    #[test]
    fn should_resolve_neutrals_to_base_for_rtl_paragraph() {
        // Base RTL: the space between L and R strongs takes the base (R) and
        // merges with the Hebrew run; "abc" stays a LTR run.
        let text = "abc שלום";
        let runs = bidi_runs(text, RTL);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].direction, LTR);
        assert_eq!(run_text(text, &runs[0]), "abc");
        assert_eq!(runs[1].direction, RTL);
        assert_eq!(run_text(text, &runs[1]), " שלום");
    }

    #[test]
    fn should_treat_edge_neutrals_as_base_direction() {
        // Leading space with no preceding strong: base (LTR) wins, so it is
        // its own run distinct from the following R strongs.
        let text = " שלום";
        let runs = bidi_runs(text, LTR);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].direction, LTR);
        assert_eq!(run_text(text, &runs[0]), " ");
        assert_eq!(runs[1].direction, RTL);
        assert_eq!(run_text(text, &runs[1]), "שלום");
    }

    #[test]
    fn should_keep_strong_l_tracked_under_rtl_base() {
        // Strong direction is independent of the base: pure LTR text is one
        // LTR run even in an RTL paragraph (placement handles the ordering).
        let runs = bidi_runs("abc", RTL);
        assert_eq!(
            runs,
            vec![BidiRun {
                direction: LTR,
                start: 0,
                end: 3
            }]
        );
    }

    #[test]
    fn should_segment_rtl_digits_as_neutral() {
        // Arabic-Indic digits inside the Arabic block are neutral in v0
        // (no EN/AN handling): with base LTR the maximal neutral segment
        // " ١٢٣" (space + digits) sits at the text edge and takes the base,
        // splitting the run after the Hebrew strongs.
        let text = "שלום ١٢٣";
        let runs = bidi_runs(text, LTR);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].direction, RTL);
        assert_eq!(run_text(text, &runs[0]), "שלום");
        assert_eq!(runs[1].direction, LTR);
        assert_eq!(run_text(text, &runs[1]), " ١٢٣");
    }

    #[test]
    fn should_degenerate_vertical_base_to_a_single_run() {
        // v0: vertical writing modes are not segmented; the whole text is
        // one run in the requested direction (layout_lines rejects it).
        let text = "abc שלום";
        let runs = bidi_runs(text, TextDirection::TopToBottom);
        assert_eq!(
            runs,
            vec![BidiRun {
                direction: TextDirection::TopToBottom,
                start: 0,
                end: text.len()
            }]
        );
    }

    #[test]
    fn should_cover_multibyte_text_exactly_once() {
        // Byte offsets must be char-boundary safe and total: Hebrew (2-byte
        // UTF-8) before ASCII strongs segments at the char boundary.
        let text = "אbc";
        let runs = bidi_runs(text, LTR);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].direction, RTL);
        assert_eq!(run_text(text, &runs[0]), "א");
        assert_eq!(runs[1].direction, LTR);
        assert_eq!(run_text(text, &runs[1]), "bc");
        assert_eq!(runs[0].end, runs[1].start);
        assert_eq!(runs[1].end, text.len());
    }
}
