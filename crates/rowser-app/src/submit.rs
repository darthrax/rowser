//! Form submission v0 (leg 63, D71): the pure submission core — the
//! submit-button classification, the form-data collection over the laid-out
//! tree, the `application/x-www-form-urlencoded` serializer, and the GET
//! query append. The window layer ([`crate::window`]) drives these: a
//! trigger (implicit Enter in a text input, a clicked or keyboard-activated
//! submit button) collects the form's data, builds the request, and rides
//! the D68 navigation surface.
//!
//! Model (v0): a control submits when it carries a `name`; the value is the
//! live form state's overlay (edit/toggle/selection — [`FormState`]) or the
//! laid-out run text (the attribute's seed — relayout rewrites run text
//! with edits, so both agree). Checkboxes/radios submit only while checked
//! (the run text carries the "on"/value-attribute submission value — the
//! D43 shape); buttons and nameless controls do not submit.
//!
//! v0 limits (recorded refinements): hidden inputs carry no run and do not
//! submit; submit-button name/value pairs do not ride; the `value`
//! attribute of options is not modeled (the option text submits);
//! disabled/`required`/validation are not modeled; a form's `method`
//! outside {get, post} fail-closes.

use std::collections::BTreeMap;

use rowser_layout::{LaidBox, LaidChild, LaidRun, RunIdentity};
use rowser_net::Url;

use crate::form::FormState;
use crate::hit::RunPath;

/// Whether the run is a submit button (leg 63, D71): a `<button>` or an
/// `<input>` whose identity type is `"submit"` — the HTML default for
/// `<button>` rides the identity's lowercased type (the D64/D70
/// activation shape's counterpart).
#[must_use = "the point of the call is the classification"]
pub(crate) fn is_submit_button(identity: &RunIdentity) -> bool {
    matches!(identity.tag.as_str(), "button" | "input")
        && identity.input_type.as_deref() == Some("submit")
}

/// The form data pairs of the form at `form_index` (leg 63, D71): every
/// named control of the form's runs at its current value, in document
/// order. The value is the live form state's overlay (edit/toggle/
/// selection — [`FormState`]) or the laid-out run text (the attribute's
/// seed — relayout rewrites run text with edits, so both agree).
/// Checkboxes/radios submit only while checked; nameless controls, buttons,
/// and every other run do not submit (the module doc's v0 limits).
pub(crate) fn collect_form_data(
    root: &LaidBox,
    form: &FormState,
    form_index: usize,
) -> Vec<(String, String)> {
    let values = form.values();
    let mut out = Vec::new();
    let mut prefix = Vec::new();
    collect_in(root, &mut prefix, &values, form, form_index, &mut out);
    out
}

/// Recursive half of [`collect_form_data`]: walks the laid-out tree
/// building run paths (the [`crate::hit::radio_siblings`] walk's shape —
/// child indices down to the inline group, then segment, then run) and
/// collects the form's controls.
fn collect_in(
    laid: &LaidBox,
    prefix: &mut Vec<usize>,
    values: &BTreeMap<RunPath, String>,
    form: &FormState,
    form_index: usize,
    out: &mut Vec<(String, String)>,
) {
    for (index, child) in laid.children.iter().enumerate() {
        match child {
            LaidChild::Block(block) => {
                prefix.push(index);
                collect_in(block, prefix, values, form, form_index, out);
                prefix.pop();
            }
            LaidChild::Inline(inline) => {
                for (segment, segment_laid) in inline.segments.iter().enumerate() {
                    for (run_index, run) in segment_laid.runs.iter().enumerate() {
                        prefix.push(index);
                        prefix.push(segment);
                        prefix.push(run_index);
                        if let Some(entry) = control_entry(run, prefix, values, form, form_index) {
                            out.push(entry);
                        }
                        prefix.pop();
                        prefix.pop();
                        prefix.pop();
                    }
                }
            }
        }
    }
}

/// One control's submission entry (leg 63, D71), or `None` when the run
/// does not submit: another form's control, a nameless control, a button,
/// or a non-data control type (the module doc's v0 limits).
fn control_entry(
    run: &LaidRun,
    path: &RunPath,
    values: &BTreeMap<RunPath, String>,
    form: &FormState,
    form_index: usize,
) -> Option<(String, String)> {
    let identity = run.identity.as_ref()?;
    let facts = identity.form.as_ref()?;
    if facts.form_index != form_index {
        return None; // Another form's control: not this submission's.
    }
    let name = identity.name.as_deref()?; // A nameless control does not submit (HTML).
    match identity.tag.as_str() {
        "input" => match identity.input_type.as_deref() {
            // Text-like inputs submit their value: the edit overlay or the
            // laid-out run text (both agree — relayout rewrites run text
            // with edits).
            Some("text") | Some("password") => Some((
                name.to_owned(),
                values
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| run.text.clone()),
            )),
            // Checkboxes/radios submit only while checked; the run text
            // carries the submission value ("on" or the value attribute —
            // the D43 shape).
            Some("checkbox") | Some("radio") => form
                .is_checked(path, identity.checked)
                .then(|| (name.to_owned(), run.text.clone())),
            // Hidden inputs carry no run (control_value None — D43);
            // submit/button/reset/image inputs are not data controls in
            // v0 (recorded refinements).
            _ => None,
        },
        // Textareas and selects submit their current value (the overlay
        // or the laid-out run text — the textarea's content / the
        // selection's option text).
        "textarea" | "select" => Some((
            name.to_owned(),
            values
                .get(path)
                .cloned()
                .unwrap_or_else(|| run.text.clone()),
        )),
        // Buttons (and every other run) do not submit in v0 (recorded:
        // the submit button's name/value pair does not ride).
        _ => None,
    }
}

/// Percent-encodes one component per the `application/x-www-form-urlencoded`
/// serializer (leg 63, D71): the unreserved set (ASCII alphanumeric plus
/// `* - . _`) rides as-is, space becomes `+`, every other byte becomes
/// `%XX` (uppercase hex). UTF-8 rides byte-by-byte.
pub(crate) fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Serializes the form data pairs per `application/x-www-form-urlencoded`
/// (leg 63, D71): `name=value` pairs joined with `&`.
pub(crate) fn encode_form_data(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", encode_component(name), encode_component(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Appends the encoded form data to the action URL as the query (leg 63,
/// D71 — the GET shape): the action's own query is kept (the data appends
/// with `&`), an empty data set appends no query (recorded refinement),
/// and the fragment survives (the query rides before it).
#[must_use = "the point of the call is the built URL"]
pub(crate) fn with_form_query(mut url: Url, query: &str) -> Url {
    if query.is_empty() {
        return url;
    }
    url.query = Some(match url.query {
        Some(existing) if !existing.is_empty() => format!("{existing}&{query}"),
        _ => query.to_owned(),
    });
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- The urlencoded serializer -------------------------------------------
    #[test]
    fn should_percent_encode_a_component_per_the_urlencoded_serializer() {
        // The unreserved set rides as-is; space becomes `+`; every other
        // byte percent-encodes (uppercase hex — the serializer shape).
        assert_eq!(encode_component("abcXYZ019"), "abcXYZ019");
        assert_eq!(encode_component("a*-._"), "a*-._", "the unreserved set");
        assert_eq!(encode_component("a b"), "a+b", "space becomes +");
        assert_eq!(encode_component("a&b=c"), "a%26b%3Dc");
        assert_eq!(encode_component("a?b#c"), "a%3Fb%23c");
        assert_eq!(encode_component("~"), "%7E", "the serializer encodes ~");
        // UTF-8 rides byte-by-byte (ä is C3 A4).
        assert_eq!(encode_component("ä"), "%C3%A4");
        assert_eq!(encode_component(""), "");
    }

    #[test]
    fn should_join_the_pairs_with_ampersands() {
        let pairs = vec![
            ("q".to_owned(), "ada lovelace".to_owned()),
            ("a".to_owned(), "1&2".to_owned()),
        ];
        assert_eq!(encode_form_data(&pairs), "q=ada+lovelace&a=1%262");
        assert_eq!(encode_form_data(&[]), "", "an empty set serializes empty");
        // An empty value still submits the pair (the browser shape).
        let pairs = vec![("plain".to_owned(), String::new())];
        assert_eq!(encode_form_data(&pairs), "plain=");
    }

    // --- The submit-button classification ------------------------------------

    #[test]
    fn should_classify_only_submit_buttons() {
        let identity = |tag: &str, input_type: Option<&str>| rowser_layout::RunIdentity {
            tag: tag.to_owned(),
            index: 0,
            href: None,
            download: None,
            input_type: input_type.map(str::to_owned),
            name: None,
            checked: false,
            options: Vec::new(),
            selected: None,
            form: None,
        };
        assert!(is_submit_button(&identity("button", Some("submit"))));
        assert!(is_submit_button(&identity("input", Some("submit"))));
        assert!(
            !is_submit_button(&identity("button", Some("button"))),
            "a type=button button does not submit"
        );
        assert!(
            !is_submit_button(&identity("button", Some("reset"))),
            "a reset button does not submit"
        );
        assert!(!is_submit_button(&identity("input", Some("text"))));
        assert!(!is_submit_button(&identity("input", None)), "fail closed");
        assert!(!is_submit_button(&identity("a", None)));
    }

    // --- The GET query append --------------------------------------------------

    #[test]
    fn should_append_the_query_to_the_action_url() {
        let action = Url::parse("http://x.test/s").unwrap();
        assert_eq!(
            with_form_query(action.clone(), "q=1").to_string(),
            "http://x.test/s?q=1"
        );
        // The action's own query is kept; the data appends with `&`.
        let action = Url::parse("http://x.test/s?keep=1").unwrap();
        assert_eq!(
            with_form_query(action, "q=1").to_string(),
            "http://x.test/s?keep=1&q=1"
        );
        // An empty data set appends no query (recorded refinement).
        let action = Url::parse("http://x.test/s").unwrap();
        assert_eq!(
            with_form_query(action.clone(), "").to_string(),
            "http://x.test/s"
        );
        // The fragment survives the append (the query rides before it).
        let action = Url::parse("http://x.test/s#f").unwrap();
        assert_eq!(
            with_form_query(action, "q=1").to_string(),
            "http://x.test/s?q=1#f"
        );
    }

    // --- The form-data collection --------------------------------------------

    /// The rich form fixture's laid-out root: every control family in one
    /// inline group inside the form block, plus a second form after it (the
    /// membership pin). Document order: body 0, form 1, q 2, t 3, select 4,
    /// option 5, option 6, checkbox 7, radio 8, radio 9, plain 10, button
    /// 11; the second form 12, its input 13.
    fn rich_form_root() -> rowser_layout::LaidBox {
        let html = "<body><form action=\"/s\">\
            <input name=\"q\" value=\"ada\">\
            <textarea name=\"t\">hi</textarea>\
            <select name=\"s\"><option>A</option><option selected>B</option></select>\
            <input type=\"checkbox\" name=\"c\" checked>\
            <input type=\"radio\" name=\"r\" value=\"1\" checked>\
            <input type=\"radio\" name=\"r\" value=\"2\">\
            <input name=\"plain\">\
            <button name=\"b\" value=\"x\">B</button>\
            </form>\
            <form action=\"/s\"><input name=\"other\" value=\"9\"></form>\
            </body>";
        let text = rowser_layout::TextContext {
            font_data: crate::sample::SAMPLE_FONT,
            face_index: 0,
        };
        crate::content::build(html, crate::sample::SAMPLE_WIDTH, &text)
            .expect("the pipeline must not fail")
            .result()
            .root
            .clone()
    }

    #[test]
    fn should_collect_the_named_controls_of_the_form_at_their_seed_values() {
        let root = rich_form_root();
        let collected = collect_form_data(&root, &FormState::new(), 1);
        assert_eq!(
            collected,
            vec![
                ("q".to_owned(), "ada".to_owned()),
                ("t".to_owned(), "hi".to_owned()),
                ("s".to_owned(), "B".to_owned()),
                ("c".to_owned(), "on".to_owned()),
                ("r".to_owned(), "1".to_owned()),
                ("plain".to_owned(), String::new()),
            ],
            "named controls submit at their seed values; the unchecked radio,\n\
             the button, and the other form's control do not"
        );
    }

    #[test]
    fn should_collect_only_the_submitting_forms_controls() {
        // The membership token: the second form shares the action, but its
        // control carries a different form_index — only form 1's controls
        // collect.
        let root = rich_form_root();
        let collected = collect_form_data(&root, &FormState::new(), 12);
        assert_eq!(
            collected,
            vec![("other".to_owned(), "9".to_owned())],
            "the second form's control collects alone"
        );
    }

    #[test]
    fn should_ride_the_form_state_overlays_into_the_collected_data() {
        // The live state rides the collection: a stepped select, an
        // unchecked checkbox, and an edited input all override their seeds.
        // The run paths are the fixture's structural paths (test scaffolding
        // — the D68 comment convention): [form block, inline group, segment,
        // run] — q 0, t 1, s 2, c 3, r1 4, r2 5, plain 6, button 7.
        let root = rich_form_root();
        let mut form = FormState::new();
        assert!(
            form.step_select(&vec![0, 0, 0, 2], 1, &["A".to_owned(), "B".to_owned()], -1),
            "the select steps to A"
        );
        assert!(
            form.set_checked(&vec![0, 0, 0, 3], true, false),
            "the checkbox unchecks"
        );
        assert!(
            form.apply_key(
                &vec![0, 0, 0, 0],
                "ada",
                &crate::form::FormKey::Character("!".into())
            ),
            "the edit changes the value"
        );
        let collected = collect_form_data(&root, &form, 1);
        assert_eq!(
            collected,
            vec![
                ("q".to_owned(), "ada!".to_owned()),
                ("t".to_owned(), "hi".to_owned()),
                ("s".to_owned(), "A".to_owned()),
                ("r".to_owned(), "1".to_owned()),
                ("plain".to_owned(), String::new()),
            ],
            "the overlays ride; the unchecked checkbox drops out"
        );
    }
}
