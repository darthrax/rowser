//! Selector queries over the realm tree: `querySelector`/`querySelectorAll`
//! (docs/decisions.md D62, leg 54).
//!
//! The v0 selector subset rides `rowser-css`'s parser (type/class/id/
//! universal simple selectors, descendant/child combinators, comma lists —
//! invalid selectors drop, the infallible posture D32/D33). Matching is
//! over the realm tree's hidden state (the D58 shape): the element's tag
//! (case-insensitive — the state carries the uppercased name), its
//! `class`/`id` attributes, and its `parent` chain for the combinators
//! (the `dom::ancestor_chain` fail-closed walk). Collection is an
//! iterative pre-order walk with the `MAX_WALK_STEPS` cap (the D58
//! discipline — a tampered cycle fails closed instead of hanging).
//!
//! The queries search the root's **descendants** — the root element itself
//! never matches (the browser semantics). The document root walks from its
//! `body` (the realm keeps every content node under it, D59); an element
//! root walks its children.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, object::builtins::JsArray,
};
use rowser_css::{
    Combinator, CompoundSelector, Selector, SelectorPart, SimpleSelector, parse_selector_list,
};

use crate::dom::{
    self, KIND_DOCUMENT, KIND_ELEMENT, MAX_WALK_STEPS, has_node_state, node_state,
    push_children_in_reverse, require_string, state_attrs, state_kids, state_kind, state_tag,
    type_error,
};

/// The `document.querySelector(selector)` / `element.querySelector(selector)`
/// method: the first element under the root matching the selector list, or
/// `null` on a miss (the browser semantics). The selector must be a string
/// (fail-closed — the browser DOMString coercion is a recorded refinement);
/// invalid selector syntax drops (the `rowser-css` infallible posture), so
/// an all-invalid list misses like any other.
pub(crate) fn query_selector_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "querySelector")?;
    let root = query_root(this, "querySelector", context)?;
    let selectors = parse_selector_list(&text);
    let matches = collect_matches(&root, &selectors, true, context)?;
    Ok(matches
        .into_iter()
        .next()
        .map_or_else(JsValue::null, JsValue::from))
}

/// The `document.querySelectorAll(selector)` / `element.querySelectorAll(
/// selector)` method: every element under the root matching the selector
/// list, in document order, as an array (empty on a miss — the browser
/// semantics). The matches are a static snapshot (a live `NodeList` is a
/// recorded refinement). Validation and fail-closed behavior mirror
/// [`query_selector_shim`].
pub(crate) fn query_selector_all_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "querySelectorAll")?;
    let root = query_root(this, "querySelectorAll", context)?;
    let selectors = parse_selector_list(&text);
    let matches = collect_matches(&root, &selectors, false, context)?;
    let array = JsArray::new(context)?;
    for element in matches {
        array.push(JsValue::from(element), context)?;
    }
    Ok(JsValue::from(array))
}

/// Resolves `this` as a query root: an element or the document (fail-closed
/// on anything else — a borrowed-method plain object, a text node, or a
/// stateless object is not a query surface).
fn query_root(this: &JsValue, who: &str, context: &mut Context) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a node")))?;
    if !has_node_state(&object, context)? {
        return Err(type_error(format!(
            "{who} requires a document or an element"
        )));
    }
    let state = node_state(&object, context)?;
    match state_kind(&state, context)? {
        KIND_ELEMENT | KIND_DOCUMENT => Ok(object),
        _ => Err(type_error(format!(
            "{who} requires a document or an element"
        ))),
    }
}

/// The walk seed for a query root: the document's `body` (its only child —
/// the realm keeps every content node under it, D59) or the element's
/// children in reverse (the pre-order pop order).
fn query_seed(root: &JsObject, context: &mut Context) -> JsResult<Vec<JsObject>> {
    let state = node_state(root, context)?;
    if state_kind(&state, context)? == KIND_DOCUMENT {
        let body = root
            .get(JsString::from("body"), context)?
            .as_object()
            .ok_or_else(|| type_error("the document body is malformed"))?;
        return Ok(vec![body]);
    }
    let kids = state_kids(&state, context)?;
    let mut stack = Vec::new();
    push_children_in_reverse(&kids, &mut stack, context)?;
    Ok(stack)
}

/// Collects the matching descendants of `root` in document order (the
/// iterative pre-order walk — the `getElementById` shape). `first_only`
/// stops at the first match (`querySelector`). Fail-closed: a malformed
/// state, a tampered cycle past the step cap, or a tampered parent chain
/// error ends the query (the D56/D58 discipline).
fn collect_matches(
    root: &JsObject,
    selectors: &[Selector],
    first_only: bool,
    context: &mut Context,
) -> JsResult<Vec<JsObject>> {
    let mut stack = query_seed(root, context)?;
    let mut out = Vec::new();
    let mut steps = 0u64;
    while let Some(node) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM tree walk hit its step cap"));
        }
        let state = node_state(&node, context)?;
        if state_kind(&state, context)? != KIND_ELEMENT {
            continue;
        }
        if matches_any(&node, selectors, context)? {
            out.push(node);
            if first_only {
                break;
            }
        }
        let kids = state_kids(&state, context)?;
        push_children_in_reverse(&kids, &mut stack, context)?;
    }
    Ok(out)
}

/// Whether any selector in the list matches the element (fail-closed — a
/// malformed state errors rather than reading as a miss).
fn matches_any(
    element: &JsObject,
    selectors: &[Selector],
    context: &mut Context,
) -> JsResult<bool> {
    for selector in selectors {
        if matches(element, selector, context)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Tests one element against one selector: the right-to-left combinator
/// resolution over the realm `parent` chain (the `rowser-css` matching
/// mirror — the realm chain is innermost first). Fail-closed on a tampered
/// chain (the `dom::ancestor_chain` guards).
fn matches(element: &JsObject, selector: &Selector, context: &mut Context) -> JsResult<bool> {
    let chain = dom::ancestor_chain(element, context)?; // [element, parent, ..., root]
    match_parts(&selector.parts, element, &chain[1..], context)
}

/// The right-to-left resolution, mirrored from `rowser-css`'s `matching.rs`
/// for the realm's innermost-first ancestor chain: the last compound must
/// match `element`, then each combinator walks the chain backwards. A
/// document or text ancestor never matches a compound (only elements carry
/// a tag).
fn match_parts(
    parts: &[SelectorPart],
    element: &JsObject,
    ancestors: &[JsObject],
    context: &mut Context,
) -> JsResult<bool> {
    let Some((last, prefix)) = parts.split_last() else {
        return Ok(false);
    };
    if !compound_matches(&last.compound, element, context)? {
        return Ok(false);
    }
    let Some(combinator) = last.combinator else {
        // First (and only) part: nothing left to match.
        return Ok(true);
    };
    match combinator {
        Combinator::Child => match ancestors.first() {
            None => Ok(false),
            Some(parent) => match_parts(prefix, parent, &ancestors[1..], context),
        },
        Combinator::Descendant => {
            // The whole prefix matches with its last compound on some
            // ancestor (innermost first) and the rest of the prefix above
            // that ancestor.
            for index in 0..ancestors.len() {
                if match_parts(prefix, &ancestors[index], &ancestors[index + 1..], context)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

/// Tests one compound selector against one realm element: every simple
/// selector must match. The tag comparison is case-insensitive (the state
/// carries the uppercased name; the parser lowercases type names); class
/// and id compare against the attribute texts (source case kept — the
/// HTML class semantics).
fn compound_matches(
    compound: &CompoundSelector,
    element: &JsObject,
    context: &mut Context,
) -> JsResult<bool> {
    let state = node_state(element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Ok(false);
    }
    let tag = state_tag(&state, context)?;
    let attrs = state_attrs(&state, context)?;
    for simple in &compound.simples {
        match simple {
            SimpleSelector::Universal => {}
            SimpleSelector::Type(name) => {
                if !name.eq_ignore_ascii_case(&tag) {
                    return Ok(false);
                }
            }
            SimpleSelector::Class(class) => {
                let value = attr_text(&attrs, "class", context)?;
                if !value.is_some_and(|text| text.split_whitespace().any(|token| token == class)) {
                    return Ok(false);
                }
            }
            SimpleSelector::Id(id) => {
                let value = attr_text(&attrs, "id", context)?;
                if !value.is_some_and(|text| text == *id) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// One attribute's text (`None` when absent). Fail-closed on a
/// non-string value (the tampered-state class — `setAttribute` only ever
/// stores strings).
fn attr_text(attrs: &JsObject, name: &str, context: &mut Context) -> JsResult<Option<String>> {
    let value = attrs.get(JsString::from(name), context)?;
    if value.is_undefined() {
        return Ok(None);
    }
    if !value.is_string() {
        return Err(type_error("the attribute value is malformed"));
    }
    Ok(value.as_string().map(|text| text.to_std_string_lossy()))
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, engine::ScriptValue};

    /// The error's rendered message — every seam error must carry one.
    fn message(error: &ScriptError) -> String {
        error.to_string()
    }

    /// Builds the query fixture: `body > div#outer.box > p` ("one") and
    /// `body > p` ("two") — document order puts the div's p first.
    fn engine_with_tree() -> JsEngine {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var outer = document.createElement('div'); \
                 outer.setAttribute('id', 'outer'); \
                 outer.setAttribute('class', 'box'); \
                 var first = document.createElement('p'); \
                 first.textContent = 'one'; \
                 outer.appendChild(first); \
                 var second = document.createElement('p'); \
                 second.textContent = 'two'; \
                 document.body.appendChild(outer); \
                 document.body.appendChild(second)",
            )
            .expect("the fixture tree builds");
        engine
    }

    #[test]
    fn should_return_the_first_matching_element_when_query_selector_is_called_on_the_document() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelector('p').textContent")
                .expect("valid source evaluates"),
            ScriptValue::String("one".to_owned()),
            "the first p in document order matches"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelector('div').id")
                .expect("valid source evaluates"),
            ScriptValue::String("outer".to_owned()),
            "the type selector matches the div"
        );
    }

    #[test]
    fn should_return_null_when_query_selector_finds_no_match() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelector('span')")
                .expect("valid source evaluates"),
            ScriptValue::Null,
            "a miss is null (the browser semantics)"
        );
    }

    #[test]
    fn should_return_all_matches_in_document_order_when_query_selector_all_is_called() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "both p elements match"
        );
        assert_eq!(
            engine
                .evaluate(
                    "document.querySelectorAll('p')[0].textContent + ',' + \
                     document.querySelectorAll('p')[1].textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("one,two".to_owned()),
            "the matches land in document order"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('p')[0] === document.querySelector('p')")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the matches keep realm object identity"
        );
    }

    #[test]
    fn should_return_an_empty_array_when_query_selector_all_finds_no_match() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('span').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "a miss is an empty array (the browser semantics)"
        );
    }

    #[test]
    fn should_match_class_and_id_and_universal_simple_selectors() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('.box').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the class selector matches the div"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('#outer').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the id selector matches the div"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('*').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(4.0),
            "the universal selector matches every element under the document \
             (body + the fixture's four elements)"
        );
    }

    #[test]
    fn should_resolve_a_descendant_combinator_across_depths() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelector('div p').textContent")
                .expect("valid source evaluates"),
            ScriptValue::String("one".to_owned()),
            "the descendant combinator matches at any depth"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('body p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "both p elements are descendants of the body — one nested, one direct"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelector('div span') === null")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a span under the div does not exist"
        );
    }

    #[test]
    fn should_resolve_a_child_combinator_against_the_immediate_parent_only() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('body > p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "only the p whose immediate parent is the body matches"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('div > p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the nested p matches the div's child combinator"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelector('div > span') === null")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the nested span candidate does not exist"
        );
    }

    #[test]
    fn should_match_a_comma_separated_selector_list() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('h1, p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "the list matches either side"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('p, div')[0].textContent")
                .expect("valid source evaluates"),
            ScriptValue::String("one".to_owned()),
            "the matches stay in document order, not selector order"
        );
    }

    #[test]
    fn should_scope_the_search_to_the_subtree_when_called_on_an_element() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.getElementById('outer').querySelector('p').textContent")
                .expect("valid source evaluates"),
            ScriptValue::String("one".to_owned()),
            "the element search finds its subtree's p"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('outer').querySelectorAll('p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the body's second p is outside the subtree"
        );
    }

    #[test]
    fn should_not_match_the_root_node_itself_when_query_selector_is_called_on_an_element() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate(
                    "var outer = document.getElementById('outer'); \
                     outer.querySelector('div') === null"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the root element itself is not a match (descendants only)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_selector_is_not_a_string() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate("document.querySelector(42)")
            .expect_err("a non-string selector fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("querySelector expects a string"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("document.querySelectorAll(null)")
            .expect_err("a non-string selector fails closed");
        assert!(
            message(&error).contains("querySelectorAll expects a string"),
            "the all-query shares the validation, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_called_on_an_object_without_node_state() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate("var query = document.querySelector; query.call({}, 'p')")
            .expect_err("a stateless this fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("querySelector requires a document or an element"),
            "the root validation carries the message, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_the_element_state_is_malformed() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate(
                "var outer = document.getElementById('outer'); \
                 outer.__rowser_script_dom.tag = 42; \
                 document.querySelector('div')",
            )
            .expect_err("a tampered tag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("the DOM node state is malformed"),
            "the state reader fails closed on a non-string tag, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_a_tampered_self_loop_meets_a_combinator() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate(
                "var outer = document.getElementById('outer'); \
                 outer.__rowser_script_dom.parent = outer; \
                 document.querySelector('div div')",
            )
            .expect_err("a tampered self-loop fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("the DOM parent chain is malformed"),
            "the ancestor walk rejects a self-loop (the D61 guard), got {error:?}"
        );
    }

    #[test]
    fn should_match_elements_of_a_hydrated_parsed_tree() {
        let document =
            rowser_dom::parse("<body><div class=\"box\"><p>one</p></div><p>two</p></body>");
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&document).expect("the document hydrates");
        assert_eq!(
            engine
                .evaluate("document.querySelector('.box p').textContent")
                .expect("valid source evaluates"),
            ScriptValue::String("one".to_owned()),
            "the hydrated tree matches the selector subset — the parser's \
             lowercased names ride the case-insensitive tag match"
        );
        assert_eq!(
            engine
                .evaluate("document.querySelectorAll('p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "both hydrated p elements match"
        );
    }
}
