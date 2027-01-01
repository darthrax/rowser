//! Form editing state (leg 24): the editable value and caret of the
//! focused form controls, keyed by the control run's [`RunPath`] — the
//! value/caret half of form interaction the baton records as remaining
//! after D41 (focusable controls).
//!
//! Pure by design (the [`crate::scroll`] and [`crate::hit`] precedent): no
//! winit types leak in — the window layer maps pressed keys onto
//! [`FormKey`], and [`FormState`] is the deterministic state machine they
//! drive, so the whole editing core is unit-testable without a display.
//!
//! Model (v0): an edit seeds lazily from the control's current laid-out
//! run text (which already carries prior edits after a re-layout) with the
//! caret at the end; printable characters insert at the caret, Backspace
//! deletes left of it, Delete deletes at it, and the arrows/Home/End move
//! it. The caret is a **character** index (a multi-byte character moves it
//! one step). Edited values feed the page's re-layout through
//! [`FormState::values`]: the app rewrites each edited control's run text
//! ([`rowser_layout::set_run_text`]) and re-layouts, so the new text
//! shapes with fresh hit geometry.
//!
//! v0 limits (recorded refinements): the caret glyph paints with leg 33
//! (see [`crate::page`]) — a focused control without an edit state carries
//! no caret; the editable input-type set is text/password.
//! Checkbox/radio toggling landed with leg 25 (the control-box rendering
//! lives in the paint layer — see [`crate::page`]); select option
//! navigation landed with leg 34 ([`FormState::step_select`], D47);
//! button activation waits for its own slice.

use std::collections::BTreeMap;

use rowser_layout::LaidRun;

use crate::hit::RunPath;

/// One platform-neutral form-edit key: the window layer maps pressed winit
/// keys onto these; [`FormState`] consumes them without knowing winit (the
/// [`crate::scroll::ScrollInput`] seam).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FormKey {
    /// One or more characters inserted at the caret.
    Character(String),
    /// Delete the character left of the caret (Backspace).
    Backspace,
    /// Delete the character at the caret (Delete).
    Delete,
    /// Move the caret one character left.
    ArrowLeft,
    /// Move the caret one character right.
    ArrowRight,
    /// Move the caret to the start of the value.
    Home,
    /// Move the caret to the end of the value.
    End,
}

/// One control's editable state: its current value plus the caret as a
/// character index (internal, leg 24).
#[derive(Debug, Clone, PartialEq)]
struct Edit {
    /// The control's current value.
    value: String,
    /// The caret's character index (0 = start, `chars().count()` = end).
    caret: usize,
}

/// The per-control editable state of the presented page (leg 24), keyed by
/// the control run's [`RunPath`]: an edit seeds lazily from the run's
/// current text, survives focus moving away and back (the value persists,
/// as in a browser), and feeds the re-layout override map ([`Self::values`]).
/// Leg 25 adds the toggled controls' checked state ([`Self::toggles`]) —
/// the same per-path liveness for checkbox/radio controls. Leg 34 adds the
/// navigated selects' selection ([`Self::selections`]) — the same per-path
/// liveness for `<select>` controls.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct FormState {
    /// The edited controls' state, keyed by run path.
    edits: BTreeMap<RunPath, Edit>,
    /// The toggled controls' checked state (leg 25), keyed by run path:
    /// an explicit override of the identity's `checked` seed.
    toggles: BTreeMap<RunPath, bool>,
    /// The navigated selects' selection (leg 34), keyed by run path: an
    /// explicit override of the identity's `selected` seed.
    selections: BTreeMap<RunPath, Selection>,
}

impl FormState {
    /// Creates the state with no edits.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The edited values keyed by run path — the re-layout override map
    /// (the app rewrites each edited run's text and re-layouts). Leg 34:
    /// a navigated select's option text rides the same map, so the
    /// selection survives every re-layout (the edits and the selections
    /// are disjoint: a control is either text-editable or a select).
    #[must_use]
    pub(crate) fn values(&self) -> BTreeMap<RunPath, String> {
        let mut values: BTreeMap<RunPath, String> = self
            .edits
            .iter()
            .map(|(path, edit)| (path.clone(), edit.value.clone()))
            .collect();
        for (path, selection) in &self.selections {
            values.insert(path.clone(), selection.text.clone());
        }
        values
    }

    /// The toggled controls' checked state keyed by run path — the display
    /// list's checked source (leg 25): a run without an override paints
    /// its identity's seed checkedness.
    #[must_use]
    pub(crate) fn checked(&self) -> &BTreeMap<RunPath, bool> {
        &self.toggles
    }

    /// The caret's character index of the control at `path`, or `None`
    /// when the control carries no edit (leg 33): the display list's
    /// caret source — the caret glyph paints only while an edit state
    /// exists (a focused control without a key press carries no caret).
    #[must_use]
    pub(crate) fn caret_at(&self, path: &RunPath) -> Option<usize> {
        self.edits.get(path).map(|edit| edit.caret)
    }

    /// Whether the checkbox/radio at `path` is checked: the stored toggle
    /// if any, else `base` (the identity's `checked` seed — the leg 25
    /// attribute's presence).
    #[must_use]
    pub(crate) fn is_checked(&self, path: &RunPath, base: bool) -> bool {
        self.toggles.get(path).copied().unwrap_or(base)
    }

    /// Stores the checked state of the control at `path` (an explicit
    /// toggle override). `base` is the identity's seed — it decides the
    /// current state while no override exists yet. Returns whether the
    /// effective state changed — the caller re-presents only on a change
    /// (the [`Self::apply_key`] precedent: no pixel change, no re-present).
    pub(crate) fn set_checked(&mut self, path: &RunPath, base: bool, checked: bool) -> bool {
        let current = self.is_checked(path, base);
        self.toggles.insert(path.clone(), checked);
        current != checked
    }

    /// Steps the select at `path` by `delta` options (leg 34): the new
    /// index clamps to the list's bounds — no wrap (recorded refinement).
    /// `base` is the identity's seed the step starts from while no
    /// override exists yet; `options` is the identity's option list.
    /// Stores the selection's index plus its text (the re-layout override
    /// text — the options live in the layout identity, not here). Returns
    /// whether the effective index changed — the caller re-layouts only on
    /// a change (the [`Self::set_checked`] precedent). Fails closed on an
    /// empty option list: nothing to navigate.
    pub(crate) fn step_select(
        &mut self,
        path: &RunPath,
        base: usize,
        options: &[String],
        delta: isize,
    ) -> bool {
        if options.is_empty() {
            return false; // Fail closed: nothing to navigate.
        }
        let current = self
            .selections
            .get(path)
            .map_or(base, |selection| selection.index);
        let next = (current as isize + delta).clamp(0, options.len() as isize - 1) as usize;
        if next == current {
            return false;
        }
        self.selections.insert(
            path.clone(),
            Selection {
                index: next,
                text: options[next].clone(),
            },
        );
        true
    }

    /// Applies one form key to the control at `path`. `base` is the run's
    /// current laid-out text: it seeds the edit on first touch (caret at
    /// the end) and is ignored afterwards (the stored value rules). Returns
    /// whether the **value** changed: the caller re-layouts on `true`; a
    /// caret-only move re-presents without re-layout (the caret glyph
    /// paints, leg 33), and a no-op changes nothing.
    pub(crate) fn apply_key(&mut self, path: &RunPath, base: &str, key: &FormKey) -> bool {
        let edit = self.edits.entry(path.clone()).or_insert_with(|| Edit {
            value: base.to_owned(),
            caret: base.chars().count(),
        });
        match key {
            FormKey::Character(text) if !text.is_empty() => {
                let at = byte_offset(&edit.value, edit.caret);
                edit.value.insert_str(at, text);
                edit.caret += text.chars().count();
                true
            }
            FormKey::Backspace => {
                if edit.caret == 0 {
                    return false;
                }
                // The character left of the caret is always in range: the
                // caret never exceeds the value's character count.
                let range = char_range(&edit.value, edit.caret - 1)
                    .expect("caret within the value's characters");
                edit.value.drain(range);
                edit.caret -= 1;
                true
            }
            FormKey::Delete => match char_range(&edit.value, edit.caret) {
                Some(range) => {
                    edit.value.drain(range);
                    true
                }
                // At the end: nothing to delete.
                None => false,
            },
            FormKey::ArrowLeft => {
                edit.caret = edit.caret.saturating_sub(1);
                false
            }
            FormKey::ArrowRight => {
                edit.caret = (edit.caret + 1).min(edit.value.chars().count());
                false
            }
            FormKey::Home => {
                edit.caret = 0;
                false
            }
            FormKey::End => {
                edit.caret = edit.value.chars().count();
                false
            }
            FormKey::Character(_) => false,
        }
    }
}

/// Whether a focused run is a text-editable control (leg 24): a
/// `<textarea>`, or an `<input>` whose type is text-like. The v0 editable
/// set is `"text"` (the HTML default) and `"password"`; widening it (email,
/// search, …) and masking password input are recorded refinements.
/// Select option navigation landed with leg 34 ([`is_select`]); button
/// activation waits for its own slice. Fails closed: an input without a
/// known type is not editable.
pub(crate) fn is_text_editable(run: &LaidRun) -> bool {
    match run.identity.as_ref() {
        Some(identity) if identity.tag == "textarea" => true,
        Some(identity) if identity.tag == "input" => matches!(
            identity.input_type.as_deref(),
            Some("text") | Some("password")
        ),
        _ => false,
    }
}

/// Which toggleable control a run is (leg 25): a checkbox flips its
/// checked state on every toggle; a radio checks itself and unchecks its
/// same-name siblings (the group semantics — [`crate::hit::radio_siblings`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToggleKind {
    /// `<input type="checkbox">`.
    Checkbox,
    /// `<input type="radio">`.
    Radio,
}

/// The run's toggle kind from its identity (leg 25): a checkbox/radio
/// input toggles; every other run — including the other input types —
/// does not. Fails closed like [`is_text_editable`]: an input without a
/// known type is not toggleable.
#[must_use = "the point of the call is the classification"]
pub(crate) fn toggle_kind(run: &LaidRun) -> Option<ToggleKind> {
    match run.identity.as_ref() {
        Some(identity) if identity.tag == "input" => match identity.input_type.as_deref() {
            Some("checkbox") => Some(ToggleKind::Checkbox),
            Some("radio") => Some(ToggleKind::Radio),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the run is a toggleable control (leg 25): a checkbox/radio
/// input ([`toggle_kind`]).
#[must_use = "the point of the call is the classification"]
pub(crate) fn is_toggleable(run: &LaidRun) -> bool {
    toggle_kind(run).is_some()
}

/// Whether the run is a `<select>` (leg 34): the option-navigation
/// target. Fails closed like [`is_text_editable`]: only a select's run
/// navigates; the window layer additionally requires a non-empty option
/// list before the arrows step the selection.
#[must_use = "the point of the call is the classification"]
pub(crate) fn is_select(run: &LaidRun) -> bool {
    run.identity
        .as_ref()
        .is_some_and(|identity| identity.tag == "select")
}

/// One select's navigated selection (leg 34): the chosen option's index
/// plus the text it carries — the index is what stepping moves from, the
/// text is the value the re-layout override map rewrites the run with
/// (the options live in the layout identity, not here).
#[derive(Debug, Clone, PartialEq)]
struct Selection {
    /// The chosen option's index.
    index: usize,
    /// The chosen option's text (the run's override value).
    text: String,
}

/// The byte offset of the character at character index `caret` (the value
/// length when the caret sits at the end).
fn byte_offset(value: &str, caret: usize) -> usize {
    value
        .char_indices()
        .nth(caret)
        .map(|(byte, _)| byte)
        .unwrap_or(value.len())
}

/// The byte range of the character at character index `index`, or `None`
/// when the index is past the end.
fn char_range(value: &str, index: usize) -> Option<std::ops::Range<usize>> {
    let (start, ch) = value.char_indices().nth(index)?;
    Some(start..start + ch.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_layout::RunIdentity;

    /// A run with the given tag/input-type identity (the classification
    /// tests' fixture shape).
    fn identity(tag: &str, input_type: Option<&str>) -> LaidRun {
        LaidRun {
            text: String::new(),
            style: Default::default(),
            identity: Some(RunIdentity {
                tag: tag.to_owned(),
                // Hand-built fixture: ids only matter for parsed trees
                // (D60 convention).
                index: 0,
                href: None,
                download: None,
                input_type: input_type.map(str::to_owned),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            fragments: Vec::new(),
            intrinsic_box: false,
        }
    }

    /// The focused control's run path in the test fixtures.
    fn path() -> Vec<usize> {
        vec![0, 0, 0]
    }

    /// A second control's run path (a sibling run in the same segment).
    fn other_path() -> Vec<usize> {
        vec![0, 0, 1]
    }

    /// The stored value at a path, panicking without an edit.
    fn value(form: &FormState, path: &Vec<usize>) -> String {
        form.values()
            .get(path)
            .cloned()
            .expect("the path carries an edit")
    }

    #[test]
    fn should_seed_the_edit_from_the_run_text_with_the_caret_at_the_end() {
        let mut form = FormState::new();
        // First touch: the value seeds from the laid-out run text ("AB")
        // and the character inserts at the end.
        assert!(form.apply_key(&path(), "AB", &FormKey::Character("C".into())));
        assert_eq!(value(&form, &path()), "ABC");
        // A caret-only move on the stored edit changes no value.
        assert!(!form.apply_key(&path(), "AB", &FormKey::Home));
        assert_eq!(value(&form, &path()), "ABC");
    }

    #[test]
    fn should_insert_a_character_at_the_caret() {
        let mut form = FormState::new();
        form.apply_key(&path(), "AB", &FormKey::Character("C".into()));
        // One step left puts the caret between B and C; inserting there
        // lands between them.
        form.apply_key(&path(), "AB", &FormKey::ArrowLeft);
        form.apply_key(&path(), "AB", &FormKey::Character("X".into()));
        assert_eq!(value(&form, &path()), "ABXC");
    }

    #[test]
    fn should_delete_left_with_backspace_and_nothing_at_the_start() {
        let mut form = FormState::new();
        // Seeded caret sits at the end: backspace removes the last character.
        assert!(form.apply_key(&path(), "ABC", &FormKey::Backspace));
        assert_eq!(value(&form, &path()), "AB");
        // At the start: a no-op, and the value does not change.
        form.apply_key(&path(), "ABC", &FormKey::Home);
        assert!(!form.apply_key(&path(), "ABC", &FormKey::Backspace));
        assert_eq!(value(&form, &path()), "AB");
    }

    #[test]
    fn should_delete_right_with_delete_and_nothing_at_the_end() {
        let mut form = FormState::new();
        form.apply_key(&path(), "ABC", &FormKey::Home);
        assert!(form.apply_key(&path(), "ABC", &FormKey::Delete));
        assert_eq!(value(&form, &path()), "BC");
        // At the end: a no-op, and the value does not change.
        form.apply_key(&path(), "ABC", &FormKey::End);
        assert!(!form.apply_key(&path(), "ABC", &FormKey::Delete));
        assert_eq!(value(&form, &path()), "BC");
    }

    #[test]
    fn should_move_the_caret_to_home_and_end() {
        let mut form = FormState::new();
        form.apply_key(&path(), "ABC", &FormKey::Home);
        form.apply_key(&path(), "ABC", &FormKey::Character("X".into()));
        assert_eq!(value(&form, &path()), "XABC");
        form.apply_key(&path(), "ABC", &FormKey::End);
        form.apply_key(&path(), "ABC", &FormKey::Character("Y".into()));
        assert_eq!(value(&form, &path()), "XABCY");
    }

    #[test]
    fn should_count_a_multibyte_character_as_one_caret_step() {
        let mut form = FormState::new();
        // Seed "AäC" (3 characters), caret at the end; one step left lands
        // between ä and C — one step, not two (ä is two bytes).
        form.apply_key(&path(), "AäC", &FormKey::ArrowLeft);
        form.apply_key(&path(), "AäC", &FormKey::Character("X".into()));
        assert_eq!(value(&form, &path()), "AäXC");
        // The caret now sits after X (between ä and X); one step left and
        // backspace removes the whole ä, not a byte of it.
        form.apply_key(&path(), "AäXC", &FormKey::ArrowLeft);
        assert!(form.apply_key(&path(), "AäXC", &FormKey::Backspace));
        assert_eq!(value(&form, &path()), "AXC");
    }

    #[test]
    fn should_keep_edits_per_control_path() {
        let mut form = FormState::new();
        form.apply_key(&other_path(), "CD", &FormKey::Character("E".into()));
        form.apply_key(&path(), "AB", &FormKey::Character("C".into()));
        assert_eq!(value(&form, &path()), "ABC");
        assert_eq!(value(&form, &other_path()), "CDE");
        assert_eq!(form.values().len(), 2);
    }

    #[test]
    fn should_treat_only_text_like_inputs_and_textareas_as_editable() {
        assert!(is_text_editable(&identity("textarea", None)));
        assert!(is_text_editable(&identity("input", Some("text"))));
        assert!(is_text_editable(&identity("input", Some("password"))));
        assert!(!is_text_editable(&identity("input", Some("checkbox"))));
        assert!(!is_text_editable(&identity("input", Some("radio"))));
        assert!(!is_text_editable(&identity("input", Some("hidden"))));
        assert!(!is_text_editable(&identity("input", None)), "fail closed");
        assert!(!is_text_editable(&identity("select", None)));
        assert!(!is_text_editable(&identity("button", None)));
        assert!(!is_text_editable(&identity("a", None)));
        let bare = LaidRun {
            text: String::new(),
            style: Default::default(),
            identity: None,
            fragments: Vec::new(),
            intrinsic_box: false,
        };
        assert!(!is_text_editable(&bare), "plain text is not a control");
    }

    // --- Checkbox/radio toggling (leg 25) ------------------------------------

    #[test]
    fn should_classify_only_checkbox_and_radio_runs_as_toggleable() {
        assert_eq!(
            toggle_kind(&identity("input", Some("checkbox"))),
            Some(ToggleKind::Checkbox)
        );
        assert_eq!(
            toggle_kind(&identity("input", Some("radio"))),
            Some(ToggleKind::Radio)
        );
        assert_eq!(toggle_kind(&identity("input", Some("text"))), None);
        assert_eq!(toggle_kind(&identity("input", None)), None, "fail closed");
        assert_eq!(toggle_kind(&identity("textarea", None)), None);
        assert_eq!(toggle_kind(&identity("select", None)), None);
        assert_eq!(toggle_kind(&identity("button", None)), None);
        assert_eq!(toggle_kind(&identity("a", None)), None);
        assert!(is_toggleable(&identity("input", Some("radio"))));
        let bare = LaidRun {
            text: String::new(),
            style: Default::default(),
            identity: None,
            fragments: Vec::new(),
            intrinsic_box: false,
        };
        assert!(!is_toggleable(&bare), "plain text is not toggleable");
    }

    #[test]
    fn should_toggle_a_checked_state_against_its_seed() {
        let mut form = FormState::new();
        let path = path();
        // No override yet: the identity's seed rules.
        assert!(!form.is_checked(&path, false));
        assert!(
            form.is_checked(&path, true),
            "the seed decides without a toggle"
        );
        // A toggle stores an explicit override.
        assert!(
            form.set_checked(&path, false, true),
            "false -> true is a change"
        );
        assert!(
            form.is_checked(&path, false),
            "the override rules over the seed"
        );
        assert!(
            !form.set_checked(&path, false, true),
            "re-setting the same state changes nothing"
        );
        assert!(
            form.set_checked(&path, false, false),
            "true -> false is a change"
        );
        // The overrides map carries the stored state for painting.
        assert_eq!(form.checked().get(&path), Some(&false));
    }

    #[test]
    fn should_expose_the_caret_of_the_edited_control() {
        let mut form = FormState::new();
        assert_eq!(form.caret_at(&path()), None, "no edit: no caret");
        // The seed puts the caret at the end of the base text; the
        // inserted character advances it.
        form.apply_key(&path(), "AB", &FormKey::Character("C".into()));
        assert_eq!(form.caret_at(&path()), Some(3));
        // Caret keys move it (the value stays).
        form.apply_key(&path(), "AB", &FormKey::ArrowLeft);
        assert_eq!(form.caret_at(&path()), Some(2));
        form.apply_key(&path(), "AB", &FormKey::Home);
        assert_eq!(form.caret_at(&path()), Some(0));
        // Per-control: another control's caret is independent.
        form.apply_key(&other_path(), "AB", &FormKey::End);
        assert_eq!(form.caret_at(&other_path()), Some(2));
        assert_eq!(form.caret_at(&path()), Some(0));
    }

    #[test]
    fn should_keep_toggles_per_control_path_and_apart_from_edits() {
        let mut form = FormState::new();
        form.set_checked(&path(), false, true);
        form.set_checked(&other_path(), true, false);
        assert_eq!(form.checked().len(), 2);
        assert!(form.is_checked(&path(), false), "the override wins");
        assert!(!form.is_checked(&other_path(), true), "the override wins");
        // Toggles and edits are separate state: an edit never seeds a
        // toggle and vice versa.
        assert!(form.values().is_empty());
        form.apply_key(&path(), "AB", &FormKey::Character("C".into()));
        assert_eq!(form.values().len(), 1);
        assert!(
            form.is_checked(&path(), false),
            "the edit left the toggle alone"
        );
    }

    // --- Select option navigation (leg 34) --------------------------------

    #[test]
    fn should_classify_only_select_runs_as_selects() {
        assert!(is_select(&identity("select", None)));
        assert!(!is_select(&identity("input", Some("text"))));
        assert!(!is_select(&identity("textarea", None)));
        assert!(!is_select(&identity("button", None)));
        assert!(!is_select(&identity("a", None)));
        let bare = LaidRun {
            text: String::new(),
            style: Default::default(),
            identity: None,
            fragments: Vec::new(),
            intrinsic_box: false,
        };
        assert!(!is_select(&bare), "plain text is not a select");
    }

    #[test]
    fn should_step_the_select_selection_within_bounds() {
        // Leg 34 (D47): the focused select steps its selection with the
        // arrows, clamped at the ends — no wrap (recorded refinement).
        // The override map's text is the observable step.
        let mut form = FormState::new();
        let options = ["A".to_owned(), "B".to_owned(), "C".to_owned()];
        assert!(
            form.values().is_empty(),
            "no selection yet — the seed stands"
        );
        // Down steps to the next option.
        assert!(
            form.step_select(&path(), 0, &options, 1),
            "the index changed"
        );
        assert_eq!(
            form.values().get(&path()),
            Some(&"B".to_owned()),
            "Down stepped"
        );
        // Down steps again.
        assert!(form.step_select(&path(), 0, &options, 1));
        assert_eq!(form.values().get(&path()), Some(&"C".to_owned()));
        // Clamped at the last option: no change, no store.
        assert!(
            !form.step_select(&path(), 0, &options, 1),
            "clamped at the end"
        );
        assert_eq!(
            form.values().get(&path()),
            Some(&"C".to_owned()),
            "the clamp stands"
        );
        // Up steps back.
        assert!(form.step_select(&path(), 0, &options, -1));
        assert_eq!(form.values().get(&path()), Some(&"B".to_owned()));
        // Up steps to the first option, then clamps there.
        assert!(form.step_select(&path(), 0, &options, -1));
        assert_eq!(form.values().get(&path()), Some(&"A".to_owned()));
        assert!(
            !form.step_select(&path(), 0, &options, -1),
            "clamped at the first"
        );
        assert_eq!(
            form.values().get(&path()),
            Some(&"A".to_owned()),
            "the seed stands"
        );
    }

    #[test]
    fn should_not_step_a_select_without_options() {
        // Fail closed: an option-less select has nothing to navigate.
        let mut form = FormState::new();
        assert!(!form.step_select(&path(), 0, &[], 1));
        assert!(form.values().is_empty(), "no text to override");
    }

    #[test]
    fn should_carry_the_selection_text_in_the_override_map() {
        // Leg 34: a navigated select's option text rides the same
        // override map as the edits, so it survives every re-layout (the
        // D43 toggles-survive-edits precedent). Edits and selections are
        // disjoint: a control is either text-editable or a select.
        let mut form = FormState::new();
        let options = ["A".to_owned(), "B".to_owned(), "C".to_owned()];
        assert!(form.step_select(&path(), 0, &options, 1)); // index 1 -> "B"
        // An edit on another control coexists in the same map.
        form.apply_key(&other_path(), "x", &FormKey::Character("y".into()));
        let values = form.values();
        assert_eq!(
            values.get(&path()),
            Some(&"B".to_owned()),
            "the selection's text rides the map"
        );
        assert_eq!(
            values.get(&other_path()),
            Some(&"xy".to_owned()),
            "the edit rides the map"
        );
        // Step again: the override tracks the selection; the edit stands.
        assert!(form.step_select(&path(), 0, &options, 1)); // index 2 -> "C"
        let values = form.values();
        assert_eq!(values.get(&path()), Some(&"C".to_owned()));
        assert_eq!(
            values.get(&other_path()),
            Some(&"xy".to_owned()),
            "the edit untouched"
        );
    }
}
