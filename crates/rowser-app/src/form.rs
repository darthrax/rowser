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
//! v0 limits (recorded refinements): the caret is state-only — no caret
//! glyph paints yet; checkbox/radio toggling and control-box rendering are
//! the coupled next slice; the editable input-type set is text/password.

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
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct FormState {
    /// The edited controls' state, keyed by run path.
    edits: BTreeMap<RunPath, Edit>,
}

impl FormState {
    /// Creates the state with no edits.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The edited values keyed by run path — the re-layout override map
    /// (the app rewrites each edited run's text and re-layouts).
    #[must_use]
    pub(crate) fn values(&self) -> BTreeMap<RunPath, String> {
        self.edits
            .iter()
            .map(|(path, edit)| (path.clone(), edit.value.clone()))
            .collect()
    }

    /// Applies one form key to the control at `path`. `base` is the run's
    /// current laid-out text: it seeds the edit on first touch (caret at
    /// the end) and is ignored afterwards (the stored value rules). Returns
    /// whether the **value** changed — a caret-only move changes no pixels
    /// (caret rendering is a recorded refinement), so the caller re-presents
    /// only on `true`.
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
/// Checkbox/radio toggling, select option navigation, and button activation
/// wait for control-box rendering (the coupled next slice). Fails closed:
/// an input without a known type is not editable.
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
        let identity = |tag: &str, input_type: Option<&str>| LaidRun {
            text: String::new(),
            style: Default::default(),
            identity: Some(RunIdentity {
                tag: tag.to_owned(),
                href: None,
                input_type: input_type.map(str::to_owned),
            }),
            fragments: Vec::new(),
        };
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
        };
        assert!(!is_text_editable(&bare), "plain text is not a control");
    }
}
