//! Selector queries over the realm tree: `querySelector`/`querySelectorAll`
//! (docs/decisions.md D62, leg 54) and the recorded D62 query-surface
//! items — `getElementsByClassName`/`matches`/`closest` (D108, leg 100).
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
    push_children_in_reverse, require_element, require_string, state_attrs, state_kids, state_kind,
    state_tag, type_error,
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

/// The `document.getElementsByClassName(name)` / `element.getElementsByClassName(
/// name)` method: every element under the root whose `class` attribute
/// contains **all** the whitespace-separated tokens of `name`, in document
/// order, as a static array (empty on a miss or an empty token list — the
/// probe-measured browser shape; a live `HTMLCollection` is a recorded
/// refinement). Token matching is exact — source case kept, the D62
/// class-selector posture; the probe-measured browser case-insensitivity is
/// a recorded divergence.
pub(crate) fn get_elements_by_class_name_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "getElementsByClassName")?;
    let root = query_root(this, "getElementsByClassName", context)?;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let matches = if tokens.is_empty() {
        Vec::new()
    } else {
        collect_class_matches(&root, &tokens, context)?
    };
    let array = JsArray::new(context)?;
    for element in matches {
        array.push(JsValue::from(element), context)?;
    }
    Ok(JsValue::from(array))
}

/// The `document.getElementsByTagName(name)` / `element.getElementsByTagName(
/// name)` method (the D131 G5 gap): every element under the root whose tag
/// matches `name`, in document order, as a static array (empty on a miss —
/// the browser shape; a live `HTMLCollection` is a recorded refinement).
/// `*` matches every element. The tag comparison is ASCII case-insensitive
/// (the state carries the uppercased name — the D62 tag-match posture).
///
/// The document root seeds from the document's kids (html), so the walk
/// reaches the **whole** tree (html, head, body, and every descendant) —
/// the head lookups the testharness rides (meta/title/head) are found
/// (the D107 hydration head mirror puts them under head). An element root
/// seeds from its children — descendants only, the root itself never
/// matches (the D62 query posture).
pub(crate) fn get_elements_by_tag_name_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = require_string(args.get_or_undefined(0), "getElementsByTagName")?;
    let root = query_root(this, "getElementsByTagName", context)?;
    let matches = collect_tag_matches(&root, &name, context)?;
    let array = JsArray::new(context)?;
    for element in matches {
        array.push(JsValue::from(element), context)?;
    }
    Ok(JsValue::from(array))
}

/// The `element.matches(selector)` method: whether the element itself
/// matches the selector list (self-inclusive; combinators reach its
/// ancestors — the probe-measured browser shape). Invalid selectors drop
/// (the D32/D33 infallible posture), so an invalid or empty list reads
/// `false` — the browser throws a `SyntaxError`, a recorded divergence.
pub(crate) fn matches_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "matches")?;
    let element = require_element(this, context, "matches")?;
    let selectors = parse_selector_list(&text);
    Ok(JsValue::from(matches_any(&element, &selectors, context)?))
}

/// The `element.closest(selector)` method: the first element in the
/// element's ancestor chain — **self inclusive**, innermost first — that
/// matches the selector list, or `null` on a miss (the probe-measured
/// browser shape). Invalid selectors drop (the D32/D33 infallible
/// posture — recorded divergence).
pub(crate) fn closest_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "closest")?;
    let element = require_element(this, context, "closest")?;
    let selectors = parse_selector_list(&text);
    let chain = dom::ancestor_chain(&element, context)?;
    for node in chain {
        let state = node_state(&node, context)?;
        if state_kind(&state, context)? != KIND_ELEMENT {
            continue;
        }
        if matches_any(&node, &selectors, context)? {
            return Ok(JsValue::from(node));
        }
    }
    Ok(JsValue::null())
}

/// The class-token collection walk: the [`collect_matches`] shape with the
/// all-tokens-present predicate (the iterative pre-order walk — the
/// `getElementById` discipline).
fn collect_class_matches(
    root: &JsObject,
    tokens: &[&str],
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
        if has_all_class_tokens(&state, tokens, context)? {
            out.push(node);
        }
        let kids = state_kids(&state, context)?;
        push_children_in_reverse(&kids, &mut stack, context)?;
    }
    Ok(out)
}

/// The tag-name collection walk: the [`collect_class_matches`] shape with
/// an ASCII case-insensitive tag predicate. Both roots seed from their
/// `kids` list — the document's kids carry the root element (html — the
/// D107 tree), so the walk reaches the whole document; an element's kids
/// are its children, so the walk stays within its descendants (the root
/// itself is never a match).
fn collect_tag_matches(
    root: &JsObject,
    name: &str,
    context: &mut Context,
) -> JsResult<Vec<JsObject>> {
    let state = node_state(root, context)?;
    let kids = state_kids(&state, context)?;
    let mut stack = Vec::new();
    push_children_in_reverse(&kids, &mut stack, context)?;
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
        if tag_name_matches(&state, name, context)? {
            out.push(node);
        }
        let kids = state_kids(&state, context)?;
        push_children_in_reverse(&kids, &mut stack, context)?;
    }
    Ok(out)
}

/// Whether the element's tag matches `name`: `*` matches every element,
/// otherwise an ASCII case-insensitive equality (the state carries the
/// uppercased name — the D62 tag-match posture). Fail-closed on a
/// malformed tag (the tampered-state class — the `state_tag` reader).
fn tag_name_matches(state: &JsObject, name: &str, context: &mut Context) -> JsResult<bool> {
    if name == "*" {
        return Ok(true);
    }
    let tag = state_tag(state, context)?;
    Ok(name.eq_ignore_ascii_case(&tag))
}

/// Whether the element's `class` attribute contains every token (exact
/// string equality — the HTML class-token shape). Fail-closed on a
/// malformed attribute value (the tampered-state class).
fn has_all_class_tokens(
    state: &JsObject,
    tokens: &[&str],
    context: &mut Context,
) -> JsResult<bool> {
    let attrs = state_attrs(state, context)?;
    let Some(value) = attr_text(&attrs, "class", context)? else {
        return Ok(false);
    };
    let present: Vec<&str> = value.split_whitespace().collect();
    Ok(tokens.iter().all(|token| present.contains(token)))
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

    /// Builds the class-query fixture on top of the query fixture: the
    /// second p gains `class="box other"` so the multi-name list has a
    /// target (the first p stays class-less).
    fn engine_with_class_fixture() -> JsEngine {
        let mut engine = engine_with_tree();
        engine
            .evaluate("second.setAttribute('class', 'box other');")
            .expect("the class fixture builds");
        engine
    }

    #[test]
    fn should_find_elements_by_class_name_in_document_order() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate("document.getElementsByClassName('box').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "the div and the second p carry the class"
        );
        assert_eq!(
            engine
                .evaluate(
                    "document.getElementsByClassName('box')[0] === outer && \
                     document.getElementsByClassName('box')[1] === second"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the matches land in document order and keep realm identity"
        );
    }

    #[test]
    fn should_require_every_class_name_when_the_list_is_space_separated() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "document.getElementsByClassName('box other').length === 1 && \
                     document.getElementsByClassName('box other')[0] === second"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "only the element carrying every token matches (the probe-measured shape)"
        );
    }

    #[test]
    fn should_match_class_name_tokens_exactly_against_the_attribute_text() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate("document.getElementsByClassName('BOX').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "the realm's class-token match is exact (the D62 class-selector posture; the browser's case-insensitivity is a recorded divergence)"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementsByClassName(' box  ').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "the token list rides whitespace splitting"
        );
    }

    #[test]
    fn should_return_an_empty_array_when_the_class_name_list_is_empty_or_a_miss() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate("document.getElementsByClassName('').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "an empty token list matches nothing (the probe-measured shape)"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementsByClassName('nope').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "a miss is an empty array"
        );
    }

    #[test]
    fn should_scope_the_class_name_search_to_the_subtree_when_called_on_an_element() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "var deep = document.createElement('span'); \
                     deep.setAttribute('class', 'box'); \
                     outer.appendChild(deep); \
                     outer.getElementsByClassName('box').length"
                )
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the element search sees its subtree's box, not the body's second p"
        );
    }

    #[test]
    fn should_read_a_static_snapshot_when_the_tree_changes_after_the_read() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "var snap = document.getElementsByClassName('box'); \
                     var deep = document.createElement('span'); \
                     deep.setAttribute('class', 'box'); \
                     document.body.appendChild(deep); \
                     snap.length"
                )
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "the array is a static snapshot (the D62/D105 posture; the browser's live HTMLCollection is a recorded divergence)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_class_name_argument_is_not_a_string() {
        let mut engine = engine_with_class_fixture();
        let error = engine
            .evaluate("document.getElementsByClassName(42)")
            .expect_err("a non-string class name fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("getElementsByClassName expects a string"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_get_elements_by_class_name_is_called_without_a_node_root() {
        let mut engine = engine_with_class_fixture();
        let error = engine
            .evaluate("var query = document.getElementsByClassName; query.call({}, 'box')")
            .expect_err("a stateless this fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("getElementsByClassName requires a document or an element"),
            "the root validation carries the message, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("typeof document.createTextNode('x').getElementsByClassName")
                .expect("valid source evaluates"),
            ScriptValue::String("undefined".to_owned()),
            "the class query is not a text-node surface"
        );
    }

    #[test]
    fn should_find_elements_by_tag_name_in_document_order() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "both p elements match"
        );
        assert_eq!(
            engine
                .evaluate(
                    "document.getElementsByTagName('p')[0] === first && \
                     document.getElementsByTagName('p')[1] === second"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the matches land in document order and keep realm identity"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('div')[0] === outer")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the div matches by tag name"
        );
    }

    #[test]
    fn should_find_the_tag_name_case_insensitively() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('P').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(2.0),
            "the tag comparison is ASCII case-insensitive (the state carries the uppercased name)"
        );
    }

    #[test]
    fn should_return_an_empty_array_when_the_tag_name_is_a_miss() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('span').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "a miss is an empty array"
        );
    }

    #[test]
    fn should_match_every_element_when_the_tag_name_is_a_wildcard() {
        let mut engine = engine_with_tree();
        // The document walk reaches the whole tree: html > (head, body),
        // body > (outer, second), outer > first — six elements.
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('*').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(6.0),
            "the wildcard matches every element under the document (html + head + body + the fixture's three)"
        );
    }

    #[test]
    fn should_reach_the_head_elements_when_the_tag_name_searches_the_document() {
        // The document walk seeds from the document's kids (html), so head
        // content (mirrored by the D107 hydration head mirror) is reached —
        // the testharness meta/title/head lookups ride it (the D131 G5 gap).
        let document = rowser_dom::parse(
            "<head><meta name=\"timeout\" content=\"long\"><title>t</title></head>\
             <body><p>x</p></body>",
        );
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&document).expect("the document hydrates");
        assert_eq!(
            engine
                .evaluate(
                    "document.getElementsByTagName('meta').length + ',' + \
                     document.getElementsByTagName('meta')[0].getAttribute('name') + ',' + \
                     document.getElementsByTagName('head').length + ',' + \
                     document.getElementsByTagName('title')[0].textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,timeout,1,t".to_owned()),
            "the head's meta/head/title are reached by the document-wide tag search"
        );
    }

    #[test]
    fn should_scope_the_tag_name_search_to_the_subtree_when_called_on_an_element() {
        let mut engine = engine_with_tree();
        assert_eq!(
            engine
                .evaluate("outer.getElementsByTagName('p').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(1.0),
            "the element search sees its subtree's p, not the body's second p"
        );
        assert_eq!(
            engine
                .evaluate("outer.getElementsByTagName('div').length")
                .expect("valid source evaluates"),
            ScriptValue::Number(0.0),
            "the root element itself is not a match (descendants only)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_tag_name_argument_is_not_a_string() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate("document.getElementsByTagName(42)")
            .expect_err("a non-string tag name fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("getElementsByTagName expects a string"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_get_elements_by_tag_name_is_called_without_a_node_root() {
        let mut engine = engine_with_tree();
        let error = engine
            .evaluate("var query = document.getElementsByTagName; query.call({}, 'p')")
            .expect_err("a stateless this fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("getElementsByTagName requires a document or an element"),
            "the root validation carries the message, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("typeof document.createTextNode('x').getElementsByTagName")
                .expect("valid source evaluates"),
            ScriptValue::String("undefined".to_owned()),
            "the tag query is not a text-node surface"
        );
    }

    #[test]
    fn should_report_self_and_ancestor_matches_when_matches_runs() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "first.matches('p') && first.matches('div p') && \
                     second.matches('p.box') && !first.matches('span')"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the element itself matches, combinators reach ancestors, and a miss reads false"
        );
        assert_eq!(
            engine
                .evaluate("second.matches('body > p') && !first.matches('body > p')")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the child combinator reads the immediate parent only"
        );
    }

    #[test]
    fn should_read_false_when_matches_receives_an_invalid_or_empty_selector() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate("!first.matches('>>>') && !first.matches('')")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the infallible posture drops invalid selectors (the D32/D33 shape; the browser throws a SyntaxError — a recorded divergence)"
        );
    }

    #[test]
    fn should_fail_closed_when_matches_receives_a_non_string_or_a_borrowed_receiver() {
        let mut engine = engine_with_class_fixture();
        let error = engine
            .evaluate("first.matches(42)")
            .expect_err("a non-string selector fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("matches expects a string"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("var match = first.matches; match.call({}, 'p')")
            .expect_err("a borrowed receiver fails closed");
        assert!(
            message(&error).contains("matches requires an element"),
            "the receiver validation carries the message, got {error:?}"
        );
    }

    #[test]
    fn should_find_the_closest_match_including_self_and_ancestors_when_closest_runs() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "first.closest('p') === first && first.closest('div') === outer && \
                     first.closest('div p') === first && first.closest('span') === null && \
                     second.closest('body') === document.body"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the walk is self-inclusive and climbs the ancestors; a miss is null (the probe-measured browser shapes)"
        );
    }

    #[test]
    fn should_fail_closed_when_closest_receives_a_non_string_or_a_borrowed_receiver() {
        let mut engine = engine_with_class_fixture();
        let error = engine
            .evaluate("first.closest(42)")
            .expect_err("a non-string selector fails closed");
        assert!(
            message(&error).contains("closest expects a string"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("var near = first.closest; near.call({}, 'p')")
            .expect_err("a borrowed receiver fails closed");
        assert!(
            message(&error).contains("closest requires an element"),
            "the receiver validation carries the message, got {error:?}"
        );
    }

    #[test]
    fn should_keep_matches_and_closest_element_only_on_the_document_and_text_nodes() {
        let mut engine = engine_with_class_fixture();
        assert_eq!(
            engine
                .evaluate(
                    "typeof document.matches + ',' + typeof document.closest + ',' + \
                     typeof document.createTextNode('x').matches + ',' + \
                     typeof document.createTextNode('x').closest"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("undefined,undefined,undefined,undefined".to_owned()),
            "the selector predicates are element-only (the probe-measured shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_closest_ancestor_chain_is_tampered_into_a_self_loop() {
        let mut engine = engine_with_class_fixture();
        let error = engine
            .evaluate(
                "outer.__rowser_script_dom.parent = outer; \
                 outer.closest('div')",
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
    fn should_match_the_query_surface_on_a_hydrated_parsed_tree() {
        let document =
            rowser_dom::parse("<body><div class=\"box\"><p class=\"deep\">one</p></div></body>");
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&document).expect("the document hydrates");
        assert_eq!(
            engine
                .evaluate(
                    "document.getElementsByClassName('box').length + ',' + \
                     document.getElementsByClassName('deep').length + ',' + \
                     document.querySelector('p').matches('.deep') + ',' + \
                     document.querySelector('p').closest('.box').className"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,1,true,box".to_owned()),
            "the class query + the selector predicates ride the hydrated tree"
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
