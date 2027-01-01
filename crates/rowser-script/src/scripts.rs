//! Inline script execution v0 (docs/decisions.md D73, leg 65): the
//! page-load script step over the parsed source tree.
//!
//! D72 made a `<script>` body survive the parse verbatim (RAWTEXT); this
//! module is the missing execution step. Collection is **pure data** over
//! the parser's tree: a pre-order walk of the whole document — head
//! included — gathering the document's classic scripts in document order
//! as [`ScriptSlot`]s, gated:
//!
//! - `src` present → an external slot carrying the `src` as written (the
//!   fetch step resolves + fills the body; the element's inline body is
//!   ignored — the browser shape; D133);
//! - `src` absent → an inline slot carrying the element's text content;
//! - `type` present and not a JavaScript MIME type (`text/javascript` /
//!   `application/javascript`, ASCII case-insensitive; absent/empty
//!   admits) → skipped (`module` and every other type included — with
//!   or without `src`);
//! - `nomodule` present → skipped (the modern-UA posture — Firefox/Chrome
//!   skip them — with or without `src`);
//! - `defer`/`async` are inert (they shape external fetch timing in the
//!   browser; the v0 pass runs every admitted slot in document order).
//!
//! Execution rides [`JsEngine::execute_script_slots`
//! (crate::JsEngine)] over the hydrated realm: **report-and-continue** —
//! each slot with a body evaluates independently, a script's failure (its
//! own [`ScriptError`](crate::ScriptError)) lands in the report, and no
//! script's failure ever fails the page or its siblings (the browser
//! posture); a bodyless slot (an external slot whose fetch failed) is
//! skipped without counting. Realm-level failures stay fail-closed (the
//! D56–D59 class).
//!
//! The attribute names are the parser's lowercased contract; hand-built
//! documents follow the same convention (the hydration docs' shape).

use rowser_dom::{Document, Element, Node};

/// One script slot in the page-load script pass (the D133 G1 collection
/// shape): an inline classic script carries its body; an external
/// classic script carries its `src` as written and no body until the
/// fetch step fills it (the browser shape — a src element's inline body
/// is ignored).
pub struct ScriptSlot {
    /// The element's `src` attribute value as written; `None` for an
    /// inline script.
    pub src: Option<String>,
    /// The body to evaluate: the inline element's text content, or the
    /// fetched external body. `None` means the slot has no body to run
    /// (an external slot whose fetch failed) — the pass skips it.
    pub body: Option<String>,
}

/// Collects the document's classic scripts — inline bodies + external
/// `src` slots — in document order (the D133 G1 shape; module docs —
/// the gate set). The walk is iterative pre-order over the whole source
/// tree — head included — so deep sources never meet a Rust recursion
/// limit (the hydration walk's discipline).
pub fn collect_script_slots(document: &Document) -> Vec<ScriptSlot> {
    let mut slots = Vec::new();
    // Pre-order with a stack of slice iterators: descending into an
    // element's children resumes the parent slice afterwards, so scripts
    // stay in strict document order (nesting included).
    let mut stack: Vec<std::slice::Iter<'_, Node>> = vec![document.children.iter()];
    while let Some(iter) = stack.last_mut() {
        let Some(node) = iter.next() else {
            stack.pop();
            continue;
        };
        if let Node::Element(element) = node {
            if element.name == "script" && admits_script(element) {
                match attribute_value(element, "src") {
                    Some(src) => slots.push(ScriptSlot {
                        src: Some(src.to_owned()),
                        body: None,
                    }),
                    None => slots.push(ScriptSlot {
                        src: None,
                        body: Some(element.text_content()),
                    }),
                }
            }
            stack.push(element.children.iter());
        }
    }
    slots
}

/// The gate (module docs): a `script` element admits the page-load pass
/// only when it carries no `nomodule` and its `type` is absent, empty,
/// or a JavaScript MIME type (ASCII case-insensitive). `src` shapes the
/// slot (external vs inline), not the admission.
fn admits_script(element: &Element) -> bool {
    if has_attribute(element, "nomodule") {
        return false;
    }
    match attribute_value(element, "type") {
        None => true,
        Some(value) => {
            let lowered = value.to_ascii_lowercase();
            lowered.is_empty()
                || matches!(
                    lowered.as_str(),
                    "text/javascript" | "application/javascript"
                )
        }
    }
}

/// The first attribute with `name`, if any (the parser lowercases names —
/// the contract the gate reads).
fn attribute_value<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attributes
        .iter()
        .find(|attribute| attribute.name == name)
        .map(|attribute| attribute.value.as_str())
}

/// Whether the element carries the attribute at all (the boolean
/// attributes — `src` with any value, `nomodule` with any value — gate).
fn has_attribute(element: &Element, name: &str) -> bool {
    attribute_value(element, name).is_some()
}

#[cfg(test)]
mod tests {
    use super::{ScriptSlot, collect_script_slots};
    use crate::{InlineScriptReport, JsEngine, ScriptError, ScriptValue};
    use rowser_dom::parse;

    /// Hydrates `source` and runs the page-load script pass, returning the
    /// report (the production shape: hydrate first, then execute).
    fn load(source: &str) -> (JsEngine, InlineScriptReport) {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse(source);
        engine.hydrate(&document).expect("the page hydrates");
        let report = engine.execute_inline_scripts(&document);
        (engine, report)
    }

    /// Evaluates `source` on `engine`, panicking on a failure.
    fn eval(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(source)
            .unwrap_or_else(|error| panic!("valid source expected: {error:?}"))
    }

    #[test]
    fn should_execute_an_inline_script_when_the_document_carries_one() {
        let (mut engine, report) = load("<body><script>window.__ran = 40 + 2;</script></body>");
        assert_eq!(report.executed, 1, "the one inline script ran");
        assert!(report.errors.is_empty(), "no script failed");
        assert_eq!(
            eval(&mut engine, "window.__ran"),
            ScriptValue::Number(42.0),
            "the script's global binding survives into the realm"
        );
    }

    #[test]
    fn should_execute_a_head_script_when_the_script_lives_in_head() {
        // The D59 body convention stands (head content never hydrates),
        // but execution walks the source tree — a head script runs.
        let (mut engine, report) = load(
            "<head><script>window.__head = 1;</script></head>\
             <body><p id=\"x\">a</p></body>",
        );
        assert_eq!(report.executed, 1, "the head script ran");
        assert_eq!(
            eval(&mut engine, "window.__head"),
            ScriptValue::Number(1.0),
            "the head script's binding survives"
        );
    }

    #[test]
    fn should_execute_scripts_in_document_order_when_several_scripts_exist() {
        let (mut engine, report) = load(
            "<script>window.__order = 'first';</script>\
             <div><script>window.__order += ',second';</script></div>\
             <script>window.__order += ',third';</script>",
        );
        assert_eq!(report.executed, 3, "all three scripts ran");
        assert_eq!(
            eval(&mut engine, "window.__order"),
            ScriptValue::String("first,second,third".to_owned()),
            "the pass walks in document order, nesting included"
        );
    }

    #[test]
    fn should_share_the_realm_between_scripts_when_one_script_declares_a_binding() {
        // Classic-script semantics: one realm per page — a binding
        // declared in one script is visible to the next.
        let (mut engine, report) =
            load("<script>var shared = 40;</script><script>shared += 2;</script>");
        assert_eq!(report.executed, 2, "both scripts ran");
        assert_eq!(
            eval(&mut engine, "shared"),
            ScriptValue::Number(42.0),
            "the second script saw the first script's binding"
        );
    }

    #[test]
    fn should_report_and_continue_when_one_script_throws() {
        // Report-and-continue (the browser posture): the throwing script
        // fails into the report; the sibling still runs.
        let (mut engine, report) = load(
            "<script>throw new TypeError('boom');</script>\
             <script>window.__after = 1;</script>",
        );
        assert_eq!(report.executed, 1, "the second script ran");
        assert_eq!(report.errors.len(), 1, "the first script's throw reported");
        assert!(
            matches!(report.errors[0], ScriptError::Runtime(_)),
            "expected a runtime error, got {:?}",
            report.errors[0]
        );
        assert_eq!(
            eval(&mut engine, "window.__after"),
            ScriptValue::Number(1.0),
            "the sibling ran despite the failure"
        );
    }

    #[test]
    fn should_report_a_syntax_error_and_still_run_the_remaining_scripts() {
        let (mut engine, report) =
            load("<script>var 1 = 2;</script><script>window.__ok = 1;</script>");
        assert_eq!(report.executed, 1, "the valid script ran");
        assert_eq!(report.errors.len(), 1, "the malformed script reported");
        assert!(
            matches!(report.errors[0], ScriptError::Syntax(_)),
            "expected a syntax error, got {:?}",
            report.errors[0]
        );
        assert_eq!(eval(&mut engine, "window.__ok"), ScriptValue::Number(1.0));
    }

    #[test]
    fn should_skip_scripts_with_a_src_attribute() {
        // External scripts ride the fetch glue (the recorded later
        // slice) — the pass never touches them, body or not.
        let (mut engine, report) = load(
            "<script src=\"app.js\">window.__no = 1;</script>\
             <script>window.__yes = 1;</script>",
        );
        assert_eq!(report.executed, 1, "only the inline script ran");
        assert_eq!(
            eval(&mut engine, "typeof window.__no"),
            ScriptValue::String("undefined".to_owned()),
            "the src script's body never evaluated"
        );
        assert_eq!(eval(&mut engine, "window.__yes"), ScriptValue::Number(1.0));
    }

    #[test]
    fn should_skip_scripts_with_a_non_javascript_type() {
        let (mut engine, report) = load(
            "<script type=\"module\">window.__m = 1;</script>\
             <script type=\"text/html\">window.__h = 1;</script>\
             <script> window.__plain = 1; </script>",
        );
        assert_eq!(report.executed, 1, "only the type-less script ran");
        assert_eq!(
            eval(&mut engine, "typeof window.__m + ',' + typeof window.__h"),
            ScriptValue::String("undefined,undefined".to_owned())
        );
        assert_eq!(
            eval(&mut engine, "window.__plain"),
            ScriptValue::Number(1.0)
        );
    }

    #[test]
    fn should_execute_scripts_with_a_javascript_mime_type() {
        let (mut engine, report) =
            load("<script type=\"TEXT/JavaScript\">window.__js = 1;</script>");
        assert_eq!(report.executed, 1, "the JS MIME type admits");
        assert_eq!(
            eval(&mut engine, "window.__js"),
            ScriptValue::Number(1.0),
            "the MIME comparison is ASCII case-insensitive"
        );
    }

    #[test]
    fn should_skip_nomodule_scripts() {
        // The modern-UA posture: Firefox/Chrome skip `nomodule` scripts.
        let (mut engine, report) = load(
            "<script nomodule>window.__legacy = 1;</script>\
             <script>window.__modern = 1;</script>",
        );
        assert_eq!(report.executed, 1, "only the modern script ran");
        assert_eq!(
            eval(&mut engine, "typeof window.__legacy"),
            ScriptValue::String("undefined".to_owned())
        );
        assert_eq!(
            eval(&mut engine, "window.__modern"),
            ScriptValue::Number(1.0)
        );
    }

    #[test]
    fn should_report_nothing_when_the_document_carries_no_scripts() {
        let (mut engine, report) = load("<body><p>plain</p></body>");
        assert_eq!(
            report,
            InlineScriptReport::default(),
            "nothing ran, nothing failed"
        );
        assert_eq!(
            eval(&mut engine, "document.body.textContent"),
            ScriptValue::String("plain".to_owned()),
            "the page still hydrated"
        );
    }

    #[test]
    fn should_see_the_hydrated_page_when_a_script_queries_the_dom() {
        // The v0 ordering: the whole document hydrates before the pass
        // runs, so a script sees every element regardless of its own
        // position (the parse-time-execution refinement stays recorded).
        let (mut engine, report) = load(
            "<p id=\"x\">hello</p>\
             <script>window.__t = document.getElementById('x').textContent;</script>",
        );
        assert_eq!(report.executed, 1);
        assert_eq!(
            eval(&mut engine, "window.__t"),
            ScriptValue::String("hello".to_owned()),
            "the script queried the hydrated page"
        );
    }

    #[test]
    fn should_count_an_empty_script_body_when_the_gate_admits_it() {
        // An empty body is a no-op evaluation (D72: empty bodies emit no
        // text) — the gate still admits it, and it counts as executed.
        let (_engine, report) = load("<script></script>");
        assert_eq!(report.executed, 1, "the empty script counts");
        assert!(report.errors.is_empty());
    }

    #[test]
    fn should_collect_script_slots_in_document_order_with_the_inline_and_external_shapes() {
        // D133 (G1): the collection carries inline bodies + external `src`
        // slots in document order — the gate set applies to both shapes
        // (`nomodule`/non-JS `type` skip with or without `src`), and `src`
        // shapes the slot: an external slot carries the `src` as written and
        // no body until the fetch step fills it (the browser shape — a
        // src element's inline body is ignored).
        let document = parse(
            "<script>window.__a = 1;</script>\
             <script src=\"one.js\"></script>\
             <div><script src=\"two.js\"></script></div>\
             <script type=\"module\" src=\"three.js\"></script>\
             <script nomodule src=\"four.js\"></script>\
             <script src=\"five.js\">window.__five = 1;</script>",
        );
        let slots = collect_script_slots(&document);
        assert_eq!(
            slots.len(),
            4,
            "the inline slot + three gated-in externals (module/nomodule skip)"
        );
        assert_eq!(slots[0].src, None, "the first slot is inline");
        assert_eq!(slots[0].body.as_deref(), Some("window.__a = 1;"));
        assert_eq!(
            slots[1].src.as_deref(),
            Some("one.js"),
            "document order — one.js"
        );
        assert_eq!(
            slots[1].body, None,
            "the external slot carries no body until the fetch step"
        );
        assert_eq!(
            slots[2].src.as_deref(),
            Some("two.js"),
            "document order — the nested two.js rides the walk"
        );
        assert_eq!(
            slots[3].src.as_deref(),
            Some("five.js"),
            "document order — five.js"
        );
        assert_eq!(
            slots[3].body, None,
            "the src element's inline body is ignored"
        );
    }

    #[test]
    fn should_execute_script_slots_in_document_order_when_the_bodies_are_present() {
        // D133 (G1): the pass runs the slot bodies in document order —
        // inline and fetched-external bodies share one realm (the
        // classic-script semantics) — and a bodyless slot (an external
        // slot whose fetch failed) is skipped without counting.
        let mut engine = JsEngine::new().expect("the engine builds");
        let slots = vec![
            ScriptSlot {
                src: Some("a.js".to_owned()),
                body: Some("window.__order = 'external';".to_owned()),
            },
            ScriptSlot {
                src: None,
                body: Some("window.__order += ',inline';".to_owned()),
            },
            ScriptSlot {
                src: Some("b.js".to_owned()),
                body: None,
            },
        ];
        let report = engine.execute_script_slots(&slots);
        assert_eq!(
            report.executed, 2,
            "the bodyless slot is skipped, not counted"
        );
        assert!(report.errors.is_empty(), "no script failed");
        assert_eq!(
            eval(&mut engine, "window.__order"),
            ScriptValue::String("external,inline".to_owned()),
            "the slots ran in document order"
        );
    }

    #[test]
    fn should_report_and_continue_when_a_script_slot_throws() {
        // The report-and-continue posture (D73) rides the slot pass too:
        // a throwing body — inline or fetched-external — fails into the
        // report; the sibling still runs.
        let mut engine = JsEngine::new().expect("the engine builds");
        let slots = vec![
            ScriptSlot {
                src: Some("a.js".to_owned()),
                body: Some("throw new TypeError('boom');".to_owned()),
            },
            ScriptSlot {
                src: None,
                body: Some("window.__after = 1;".to_owned()),
            },
        ];
        let report = engine.execute_script_slots(&slots);
        assert_eq!(report.executed, 1, "the sibling ran");
        assert_eq!(report.errors.len(), 1, "the throw reported");
        assert!(matches!(report.errors[0], ScriptError::Runtime(_)));
        assert_eq!(
            eval(&mut engine, "window.__after"),
            ScriptValue::Number(1.0),
            "the sibling ran despite the failure"
        );
    }
}
