//! Hydration v0: mirroring a parsed `rowser-dom` document into the realm
//! (docs/decisions.md D59, leg 51; the element map D60, leg 52).
//!
//! The baton records hydration as the DOM bridge's (D58) next slice: a
//! parsed page's content becomes realm-visible through the existing node
//! builders. The parsed tree is pure data (no parent pointers, no interior
//! mutability), so hydration is a **mirror builder**: it walks the source
//! tree iteratively and builds realm nodes through [`dom`](crate::dom)'s
//! constructors, linking them with the same hidden-state shape the
//! script-side bindings produce. Hydrated elements are full event targets
//! with no rework (the D57/D58 per-element shims attach at build time).
//!
//! Hydration also rebuilds the **element map** (D60): source element id →
//! realm element — the identity seam the app-side windowed click→dispatch
//! wiring resolves a hit run's identity index through. The map is rebuilt
//! wholesale on every hydration (the page-load semantics the body
//! replacement follows).
//!
//! The content convention mirrors the layout root (D34): the first `<body>`
//! element in document order (pre-order search) supplies the hydrated
//! content when the parsed document carries one; otherwise every top-level
//! node lands under the realm body. Since D107 the first `<head>` element
//! (pre-order search) likewise mirrors its children into the realm head
//! (cleared first — the page-load semantics); a source without a head
//! leaves the realm head untouched (the D59 posture). Doctype and comment
//! nodes never land (the realm has no such node kinds in v0 — recorded).
//! Hydration replaces the body's and the head's existing content (the
//! page-load semantics).
//!
//! Fail-closed (the D56–D58 class): a realm-operation failure is a
//! [`ScriptError::Engine`](crate::ScriptError::Engine). The source tree is
//! finite and acyclic by construction, so the walk cannot hang; every step
//! is iterative (no Rust recursion limit on deep sources).

use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, object::builtins::JsArray};
use rowser_dom::{Attribute, Document, Node};
use std::collections::HashMap;

use crate::dom::{
    KIND_ELEMENT, build_element, build_text_node, engine_error, node_state, state_attrs,
    state_kids, state_kind, type_error,
};
use crate::engine::ScriptError;

/// Mirrors a parsed [`Document`] into the realm's `document.body`
/// (module docs), returning the element map (D60): source element id →
/// realm element. Fail-closed: a realm-operation failure is a
/// [`ScriptError::Engine`]; the source tree is finite and acyclic, so the
/// walk cannot hang.
pub(crate) fn hydrate(
    context: &mut Context,
    document: &Document,
) -> Result<HashMap<usize, JsObject>, ScriptError> {
    hydrate_inner(context, document).map_err(engine_error)
}

/// The hydration walk: resolve the realm body, clear it, mirror the
/// source head onto the realm head (D107) and the source content onto the
/// body (the worklist keeps every step iterative).
fn hydrate_inner(context: &mut Context, document: &Document) -> JsResult<HashMap<usize, JsObject>> {
    let body = realm_body(context, "hydrate into")?;
    clear_children(&body, context)?;
    let content = find_body(document).unwrap_or(&document.children);
    // D60: the element map — source element id → realm element — rebuilt
    // per hydration (the page-load semantics the body replacement follows).
    let mut map: HashMap<usize, JsObject> = HashMap::new();
    // The worklist pairs a source child list with its realm parent; a
    // parent's children are appended in source order within one pass, so
    // the kids lists stay in document order.
    let mut work: Vec<(&[Node], JsObject)> = vec![(content, body)];
    // D107: the head mirror — the source head's children replace the
    // realm head's content (the page-load semantics); a source without a
    // head leaves the realm head untouched.
    if let Some(head_children) = find_head(document) {
        let head = realm_head(context, "hydrate into")?;
        clear_children(&head, context)?;
        work.push((head_children, head));
    }
    while let Some((nodes, parent)) = work.pop() {
        for node in nodes {
            match node {
                Node::Doctype(_) | Node::Comment(_) => continue,
                Node::Text(text) => {
                    let child = build_text_node(context, text.text.clone())?;
                    link_child(&parent, &child, context)?;
                }
                Node::Element(element) => {
                    let child = build_element(context, element.name.clone())?;
                    set_attributes(&child, &element.attributes, context)?;
                    // The media seed (D172): the state-relevant attributes
                    // seed the element state at hydration (the page-load
                    // shape — the src attribute rides the load shape).
                    if crate::media::is_media_tag(&element.name) {
                        crate::media::seed_attributes(&child, context)?;
                    }
                    // The track seed (D187): the captions' attribute seed
                    // rides the same page-load shape as the media seed.
                    if crate::track::is_track_tag(&element.name) {
                        crate::track::seed_track_attributes(&child, context)?;
                    }
                    link_child(&parent, &child, context)?;
                    map.insert(element.id, child.clone());
                    if !element.children.is_empty() {
                        work.push((element.children.as_slice(), child));
                    }
                }
            }
        }
    }
    Ok(map)
}

/// Resolves the realm's `document.body` as an element node (fail-closed on
/// a missing, replaced, or tampered document/body — the D56 class). The
/// `purpose` labels the failure message (the hydration walk and the D83
/// snapshot walk share the resolution).
pub(crate) fn realm_body(context: &mut Context, purpose: &str) -> JsResult<JsObject> {
    let document = realm_document(context, purpose)?;
    let body = document
        .get(JsString::from("body"), context)?
        .as_object()
        .ok_or_else(|| type_error("the document body is malformed"))?;
    let state = node_state(&body, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error("the document body is malformed"));
    }
    Ok(body)
}

/// Resolves the realm's `document` global as a node (fail-closed on a
/// missing or replaced document — the D56 class; the body and head
/// resolutions share it).
fn realm_document(context: &mut Context, purpose: &str) -> JsResult<JsObject> {
    let global = context.global_object();
    global
        .get(JsString::from("document"), context)?
        .as_object()
        .ok_or_else(|| type_error(format!("the realm has no document to {purpose}")))
}

/// Resolves the realm's head element for the hydration mirror (D107):
/// fail-closed on a missing document (the D56 class) and on an absent
/// head — the mirror needs a target, where the `document.head` accessor
/// reads null (the probe-measured browser shape).
fn realm_head(context: &mut Context, purpose: &str) -> JsResult<JsObject> {
    let document = realm_document(context, purpose)?;
    crate::dom::document_head_element(&document, context)?
        .ok_or_else(|| type_error("the realm has no head to hydrate into"))
}

/// The iterative pre-order search for the first `<head>` element's child
/// list (the D107 head mirror — the `find_body` shape).
fn find_head(document: &Document) -> Option<&[Node]> {
    let mut stack: Vec<&Node> = document.children.iter().rev().collect();
    while let Some(node) = stack.pop() {
        if let Some(element) = node.as_element() {
            if element.name == "head" {
                return Some(&element.children);
            }
            stack.extend(element.children.iter().rev());
        }
    }
    None
}

/// Drops the parent's children (the page-load replacement): each child's
/// parent link clears and the kids list is replaced with an empty one
/// (the `detach` replacement pattern — arrays have no in-place clear in
/// the safe API).
fn clear_children(parent: &JsObject, context: &mut Context) -> JsResult<()> {
    let state = node_state(parent, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = kids.at(position as i64, context)?;
        let child = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        let child_state = node_state(&child, context)?;
        child_state.set(JsString::from("parent"), JsValue::null(), true, context)?;
    }
    let replacement = JsArray::new(context)?;
    state.set(
        JsString::from("kids"),
        JsObject::from(replacement),
        true,
        context,
    )?;
    Ok(())
}

/// Links a freshly built `child` onto `parent`: the push onto the kids list
/// and the parent link (the `appendChild` mechanics without the move or the
/// cycle guard — the source tree is acyclic by construction and the child
/// is new, so neither can trigger).
fn link_child(parent: &JsObject, child: &JsObject, context: &mut Context) -> JsResult<()> {
    let parent_state = node_state(parent, context)?;
    let kids = state_kids(&parent_state, context)?;
    kids.push(child.clone(), context)?;
    let child_state = node_state(child, context)?;
    child_state.set(
        JsString::from("parent"),
        JsValue::from(parent.clone()),
        true,
        context,
    )?;
    Ok(())
}

/// Stores the parsed attributes onto the element (names and values as the
/// parser produced them — lowercased names, decoded values; a hand-built
/// document's names ride verbatim, recorded).
fn set_attributes(
    element: &JsObject,
    attributes: &[Attribute],
    context: &mut Context,
) -> JsResult<()> {
    let state = node_state(element, context)?;
    let attrs = state_attrs(&state, context)?;
    for attribute in attributes {
        attrs.set(
            JsString::from(attribute.name.as_str()),
            JsString::from(attribute.value.as_str()),
            true,
            context,
        )?;
    }
    Ok(())
}

/// The iterative pre-order search for the first `<body>` element's child
/// list (the layout root's convention, D34 — layout's `find_element` is
/// recursive; this walk stays iterative for deep sources).
fn find_body(document: &Document) -> Option<&[Node]> {
    let mut stack: Vec<&Node> = document.children.iter().rev().collect();
    while let Some(node) = stack.pop() {
        if let Some(element) = node.as_element() {
            if element.name == "body" {
                return Some(&element.children);
            }
            stack.extend(element.children.iter().rev());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, ScriptValue};
    use rowser_dom::{Attribute, Document, Element, Node, Text, parse};

    /// Evaluates `source` on a hydrated engine, expecting a [`ScriptValue`].
    fn eval(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(source)
            .unwrap_or_else(|error| panic!("valid source expected: {error:?}"))
    }

    #[test]
    fn should_hydrate_the_body_content_when_the_document_carries_a_body() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse(
            "<!DOCTYPE html><html><head><title>T</title></head>\
             <body><div id=\"main\"><p>Hello</p></div></body></html>",
        );
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "document.getElementById('main').tagName + ',' \
                 + document.body.textContent + ',' \
                 + (document.getElementById('main').parentNode === document.body)"
            ),
            ScriptValue::String("DIV,Hello,true".to_owned()),
            "the realm body carries the source body's content — the head's content \
             lands in the realm head (the D107 mirror)"
        );
    }

    #[test]
    fn should_hydrate_attributes_onto_top_level_elements_when_no_body_exists() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<a id=\"l\" href=\"/x\" class=\"link\">A</a>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var a = document.getElementById('l'); \
                 a.getAttribute('href') + ',' + a.className + ',' \
                 + (a.getAttribute('nope') === null)"
            ),
            ScriptValue::String("/x,link,true".to_owned()),
            "the parsed attributes land under their HTML names"
        );
    }

    #[test]
    fn should_link_hydrated_nesting_and_keep_identity_when_ids_are_queried() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<div id=\"o\"><span id=\"i\">x</span></div>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var o = document.getElementById('o'); \
                 var i = document.getElementById('i'); \
                 (i.parentNode === o) + ',' + (document.getElementById('i') === i) + ',' \
                 + (o.parentNode === document.body)"
            ),
            ScriptValue::String("true,true,true".to_owned()),
            "the nested parents link and the id search keeps object identity"
        );
    }

    #[test]
    fn should_hydrate_text_nodes_and_accept_appends_when_the_body_is_filled() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<p id=\"p\">ab</p>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var p = document.getElementById('p'); var before = p.textContent; \
                 p.appendChild(document.createTextNode('c')); \
                 before + ',' + p.textContent"
            ),
            ScriptValue::String("ab,abc".to_owned()),
            "the hydrated text rides the textContent and the kids list takes appends"
        );
    }

    #[test]
    fn should_hydrate_top_level_nodes_under_the_body_when_no_body_exists() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<div id=\"x\">y</div>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "(document.getElementById('x').parentNode === document.body) + ',' \
                 + document.body.textContent"
            ),
            ScriptValue::String("true,y".to_owned()),
            "the layout content convention: top-level nodes land under the realm body"
        );
    }

    #[test]
    fn should_make_hydrated_elements_event_targets_when_click_runs_on_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<button id=\"b\">x</button>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var b = document.getElementById('b'); var got = ''; \
                 b.addEventListener('click', function (e) { \
                     got = e.type + ',' + (this === b) + ',' + (e.target === b); \
                 }); \
                 b.click(); \
                 got"
            ),
            ScriptValue::String("click,true,true".to_owned()),
            "a hydrated element is a full event target — the D57 shims need no rework"
        );
    }

    #[test]
    fn should_replace_the_body_content_when_the_engine_hydrates_again() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<p id=\"one\">a</p>"))
            .expect("the first page hydrates");
        engine
            .hydrate(&parse("<p id=\"two\">b</p>"))
            .expect("the second page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "(document.getElementById('one') === null) + ',' \
                 + (document.getElementById('two') !== null) + ',' \
                 + document.body.textContent"
            ),
            ScriptValue::String("true,true,b".to_owned()),
            "hydration is a page load: the body content is replaced"
        );
    }

    #[test]
    fn should_skip_doctype_and_comment_nodes_when_hydrating() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<!DOCTYPE html><!-- c --><p id=\"x\">a</p>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "(document.getElementById('x') !== null) + ',' \
                 + document.body.textContent"
            ),
            ScriptValue::String("true,a".to_owned()),
            "the realm has no doctype/comment node kinds in v0 — they never land"
        );
    }

    #[test]
    fn should_hydrate_a_hand_built_document_when_the_api_takes_pure_data() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = Document {
            children: vec![Node::Element(Element {
                name: "div".to_owned(),
                // Hand-built documents assign ids by convention (the
                // parser's document-order ids only matter for parsed
                // trees — D60).
                id: 0,
                attributes: vec![Attribute {
                    name: "id".to_owned(),
                    value: "manual".to_owned(),
                }],
                children: vec![Node::Text(Text {
                    text: "m".to_owned(),
                })],
            })],
        };
        engine
            .hydrate(&document)
            .expect("the hand-built page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "document.getElementById('manual').tagName + ',' \
                 + document.getElementById('manual').textContent"
            ),
            ScriptValue::String("DIV,m".to_owned()),
            "the API takes the parser's pure-data tree — no parse required"
        );
    }

    #[test]
    fn should_keep_whitespace_text_when_hydrating_mixed_content() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse("<p>a <b>b</b> c</p>");
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(&mut engine, "document.body.textContent"),
            ScriptValue::String("a b c".to_owned()),
            "the parser keeps source whitespace verbatim — hydration mirrors it"
        );
    }

    #[test]
    fn should_hydrate_an_empty_document_into_an_empty_body() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&Document::default())
            .expect("the empty document hydrates");
        assert_eq!(
            eval(&mut engine, "document.body.textContent"),
            ScriptValue::String(String::new()),
            "an empty document leaves the body empty"
        );
    }

    #[test]
    fn should_fail_closed_when_the_realm_document_or_body_is_tampered_away() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("document = 42;")
            .expect("valid source evaluates");
        let error = engine
            .hydrate(&parse("<p>x</p>"))
            .expect_err("a replaced document fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
        assert!(
            !error.to_string().is_empty(),
            "the failure carries a message"
        );

        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("document.body = 42;")
            .expect("valid source evaluates");
        let error = engine
            .hydrate(&parse("<p>x</p>"))
            .expect_err("a replaced body fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
    }

    #[test]
    fn should_hydrate_the_head_content_into_the_realm_head_when_the_document_carries_one() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse(
            "<!DOCTYPE html><html><head><title>T</title>\
             <meta name=\"v\" content=\"1\"></head><body><p>Hi</p></body></html>",
        );
        engine.hydrate(&document).expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "document.head.children.length + ',' \
                 + (document.head.parentNode === document.documentElement) + ',' \
                 + document.title + ',' + document.body.textContent"
            ),
            ScriptValue::String("2,true,T,Hi".to_owned()),
            "the source head's children mirror into the realm head and the title \
             reads through them"
        );
    }

    #[test]
    fn should_clear_the_head_content_when_the_engine_hydrates_again() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse(
                "<html><head><title>T1</title></head><body>a</body></html>",
            ))
            .expect("the first page hydrates");
        engine
            .hydrate(&parse(
                "<html><head><title>T2</title></head><body>b</body></html>",
            ))
            .expect("the second page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "document.title + ',' + document.head.children.length"
            ),
            ScriptValue::String("T2,1".to_owned()),
            "hydration is a page load: the head content is replaced wholesale"
        );
    }

    #[test]
    fn should_fail_closed_when_the_realm_head_is_removed_before_hydrating_a_head_carrying_page() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<p>x</p>"))
            .expect("the first page hydrates");
        engine
            .evaluate("document.documentElement.removeChild(document.head);")
            .expect("valid source evaluates");
        let error = engine
            .hydrate(&parse(
                "<html><head><title>T</title></head><body>b</body></html>",
            ))
            .expect_err("a removed realm head fails the head mirror closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
    }

    #[test]
    fn should_leave_the_realm_head_alone_when_the_source_carries_no_head() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<p id=\"p\">x</p>"))
            .expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "(document.head !== null) + ',' + JSON.stringify(document.title) + ',' \
                 + document.body.textContent"
            ),
            ScriptValue::String("true,\"\",x".to_owned()),
            "a source without a head leaves the realm head untouched (the D59 \
             posture for head-less sources)"
        );
    }

    #[test]
    fn should_read_the_parsed_attributes_by_their_lowercased_names() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<div ID=x class=p>text</div>"))
            .expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var d = document.body.firstChild; \
                 d.attributes.item(0).name + '|' + d.getAttribute('id') + '|' \
                     + d.getAttribute('class')"
            ),
            ScriptValue::String("id|x|p".to_owned()),
            "the parsed names ride the parser's lowercased contract (the semantic pin — the \
             attribute-name rule must not break the hydration path)"
        );
    }

    #[test]
    fn should_read_the_parser_lowercased_name_consistent_with_the_script_surface() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<div ID=x class=p>text</div>"))
            .expect("the page hydrates");
        assert_eq!(
            eval(
                &mut engine,
                "var d = document.body.firstChild; \
                 d.getAttribute('ID') + '|' + d.attributes.item(0).name + '|' \
                     + d.getAttribute('class') + '|' \
                     + (d.setAttribute('CLASS', 'q'), d.className)"
            ),
            ScriptValue::String("x|id|p|q".to_owned()),
            "the parsed names and the script surface share one lowercase model: the case- \
             insensitive read finds the parsed id, and the mixed-case set replaces the \
             parsed class (the probe-measured E shape)"
        );
    }
}
