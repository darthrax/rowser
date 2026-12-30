//! Inline script execution v0 (docs/decisions.md D73, leg 65): the
//! page-load script step over the parsed source tree.
//!
//! D72 made a `<script>` body survive the parse verbatim (RAWTEXT); this
//! module is the missing execution step. Collection is **pure data** over
//! the parser's tree: a pre-order walk of the whole document — head
//! included — gathering the bodies of the inline classic scripts in
//! document order, gated:
//!
//! - `src` present → skipped (external scripts ride the fetch glue — the
//!   recorded later slice);
//! - `type` present and not a JavaScript MIME type (`text/javascript` /
//!   `application/javascript`, ASCII case-insensitive; absent/empty
//!   admits) → skipped (`module` and every other type included);
//! - `nomodule` present → skipped (the modern-UA posture — Firefox/Chrome
//!   skip them);
//! - `defer`/`async` are inert inline (they only shape external fetches —
//!   no gating).
//!
//! Execution rides [`JsEngine::execute_inline_scripts`
//! (crate::JsEngine)] over the hydrated realm: **report-and-continue** —
//! each gated-in script evaluates independently, a script's failure (its
//! own [`ScriptError`](crate::ScriptError)) lands in the report, and no
//! script's failure ever fails the page or its siblings (the browser
//! posture). Realm-level failures stay fail-closed (the D56–D59 class).
//!
//! The attribute names are the parser's lowercased contract; hand-built
//! documents follow the same convention (the hydration docs' shape).

use rowser_dom::{Document, Element, Node};

/// Collects the bodies of the document's inline classic scripts in
/// document order (module docs — the gate set). The walk is iterative
/// pre-order over the whole source tree — head included — so deep sources
/// never meet a Rust recursion limit (the hydration walk's discipline).
pub(crate) fn collect_inline_scripts(document: &Document) -> Vec<String> {
    let mut bodies = Vec::new();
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
            if element.name == "script" && admits_inline(element) {
                bodies.push(element.text_content());
            }
            stack.push(element.children.iter());
        }
    }
    bodies
}

/// The gate (module docs): a `script` element admits inline execution
/// only when it carries no `src` and no `nomodule`, and its `type` is
/// absent, empty, or a JavaScript MIME type (ASCII case-insensitive).
fn admits_inline(element: &Element) -> bool {
    if has_attribute(element, "src") || has_attribute(element, "nomodule") {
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
}
