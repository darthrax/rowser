//! Realm snapshot v0: the realm tree mirrored back into a `rowser-dom`
//! document + a canonical signature (docs/decisions.md D83, leg 75).
//!
//! Hydration (D59) mirrors a parsed document into the realm; this module
//! mirrors the realm back — the reverse walk that lets the windowed path
//! re-lay-out the page from the realm's live state (the realm→layout
//! wiring). The walker is the hydration walk's mirror: an iterative
//! pre-order walk of the realm body producing the layout-root content
//! convention (a single `body` element carrying the realm body's content),
//! parser-convention element ids (document order, restarting per snapshot
//! — the D60 token), and a length-prefixed canonical signature (the
//! equality key the windowed tick's sync step compares against the
//! baseline the presented layout represents).
//!
//! The walker's guards follow the realm-side discipline: a malformed or
//! tampered node state is a native `TypeError` mapped to
//! [`ScriptError::Engine`](crate::ScriptError::Engine) (the D56–D58
//! class); a self-loop child fails immediately; a tampered non-self-loop
//! cycle fails closed at the shared walk cap (the D58/D61 class — slow
//! but bounded). Attribute names ride the realm object's key order (the
//! insertion order — string keys stable, index-shaped keys ride as their
//! decimal form); text nodes ride verbatim (the parser's fidelity —
//! normalization stays a layout concern).
//!
//! The element map (new id → realm element) is captured alongside the
//! document and rides a pending slot on the engine until
//! [`JsEngine::commit_realm_snapshot`](crate::JsEngine::commit_realm_snapshot)
//! installs it — the vendored engine's types never cross the crate API
//! (D55). The map commits only together with a re-layout: the snapshot's
//! ids replace the parser's ids in the presented tree, so the app relayouts
//! from the snapshot's document before committing (the windowed sync step
//! owns that pairing).

use boa_engine::{Context, JsObject, JsResult, JsString, property::PropertyKey};
use rowser_dom::{Attribute, Document, Element, Node, Text};
use std::collections::HashMap;

use crate::dom::{
    KIND_ELEMENT, KIND_TEXT, MAX_WALK_STEPS, node_state, state_attrs, state_kids, state_kind,
    state_tag, state_text, type_error,
};
use crate::hydration::realm_body;

/// A realm snapshot (D83): the realm body mirrored into a layout-ready
/// [`Document`] (the single-`body` content convention, D34/D59) plus the
/// canonical [`signature`](RealmSnapshot::signature) of the realm state it
/// mirrors. The element map rides the engine's pending slot until
/// [`JsEngine::commit_realm_snapshot`](crate::JsEngine::commit_realm_snapshot)
/// installs it (the D55 discipline — the vendored types never cross the
/// crate API).
#[derive(Debug)]
pub struct RealmSnapshot {
    /// The layout-ready document: one `body` element carrying the realm
    /// body's content (tags lowercased back to the HTML convention,
    /// attributes in realm key order, text verbatim, parser-convention
    /// ids in document order).
    pub document: Document,
    /// The canonical signature of the realm state (length-prefixed, so
    /// equal signatures mean equal mirrored content). The windowed tick's
    /// sync step compares it against the baseline the presented layout
    /// represents.
    pub signature: String,
}

/// The canonical signature of the realm's current body content (the
/// D83 equality key). The full snapshot's document and map are built and
/// discarded — surface builds are rare, so the shared walker keeps one
/// implementation. Fail-closed like [`snapshot`].
pub(crate) fn realm_signature(context: &mut Context) -> JsResult<String> {
    let (_, _, signature) = snapshot(context)?;
    Ok(signature)
}

/// Mirrors the realm body into a layout-ready [`Document`], capturing the
/// element map (new document-order id → realm element) and the canonical
/// signature (module docs). Fail-closed: a malformed or tampered realm
/// state is a native `TypeError`; a self-loop fails immediately; a tampered
/// cycle fails closed at the walk cap.
pub(crate) fn snapshot(
    context: &mut Context,
) -> JsResult<(Document, HashMap<usize, JsObject>, String)> {
    let body = realm_body(context, "snapshot the realm")?;
    let mut walker = Walker::new();
    walker.open_element(&body, context)?;
    loop {
        if let Some(child) = walker.take_child() {
            walker.visit_child(&child, context)?;
        } else if !walker.close_top() {
            break;
        }
    }
    Ok(walker.finish())
}

/// One open element in the snapshot walk: the realm facts read at open
/// time (the tag, the attributes, the kids list — a snapshot, so a realm
/// mutation mid-walk cannot reshape the traversal) and the document-side
/// state accumulating below it.
struct Frame {
    /// The realm element object (the self-loop guard's comparison key).
    realm: JsObject,
    /// The lowercased tag name (the HTML convention — the realm state
    /// stores the uppercased form, D62).
    tag: String,
    /// The parser-convention element id (document order — D60).
    id: usize,
    /// The attributes in realm key order.
    attributes: Vec<Attribute>,
    /// The realm kids list, snapshotted at open.
    kids: Vec<JsObject>,
    /// The next kid to visit.
    next: usize,
    /// The document-side children accumulated so far.
    children: Vec<Node>,
}

/// The walk's mutable state: the id counter, the step cap, the signature
/// being built, the captured element map, the open-frame stack, and the
/// document-level children.
struct Walker {
    next_id: usize,
    steps: u64,
    signature: String,
    map: HashMap<usize, JsObject>,
    stack: Vec<Frame>,
    doc_children: Vec<Node>,
}

impl Walker {
    fn new() -> Self {
        Self {
            next_id: 0,
            steps: 0,
            signature: String::new(),
            map: HashMap::new(),
            stack: Vec::new(),
            doc_children: Vec::new(),
        }
    }

    /// Takes the top frame's next kid (`None` when the top is exhausted or
    /// the stack is empty — the caller closes or stops).
    fn take_child(&mut self) -> Option<JsObject> {
        let top = self.stack.last_mut()?;
        if top.next < top.kids.len() {
            let child = top.kids[top.next].clone();
            top.next += 1;
            Some(child)
        } else {
            None
        }
    }

    /// Opens one realm element: reads its facts (fail-closed), assigns its
    /// document-order id, captures it in the element map, emits the open
    /// token, and pushes its frame.
    fn open_element(&mut self, object: &JsObject, context: &mut Context) -> JsResult<()> {
        self.steps += 1;
        if self.steps > MAX_WALK_STEPS {
            return Err(type_error("the realm DOM tree exceeds the walk cap"));
        }
        let state = node_state(object, context)?;
        if state_kind(&state, context)? != KIND_ELEMENT {
            return Err(type_error(
                "the realm DOM tree carries a non-element node where an element is expected",
            ));
        }
        let tag = state_tag(&state, context)?.to_ascii_lowercase();
        let attributes = read_attributes(&state, context)?;
        let id = self.next_id;
        self.next_id += 1;
        self.map.insert(id, object.clone());
        self.signature.push_str(&open_token(&tag, &attributes));
        let kids_array = state_kids(&state, context)?;
        let kids_len = kids_array.length(context)?;
        let mut kids = Vec::new();
        for position in 0..kids_len {
            // JS array lengths cap at 2^32-1, so the index always fits an i64.
            let value = kids_array.at(position as i64, context)?;
            let child = value
                .as_object()
                .ok_or_else(|| type_error("the DOM children list is malformed"))?;
            kids.push(child);
        }
        self.stack.push(Frame {
            realm: object.clone(),
            tag,
            id,
            attributes,
            kids,
            next: 0,
            children: Vec::new(),
        });
        Ok(())
    }

    /// Visits one kid: the step cap, the self-loop guard, then the kind
    /// dispatch (an element opens a frame; a text node rides verbatim; any
    /// other kind fails closed — the realm carries element and text nodes
    /// only, D58).
    fn visit_child(&mut self, child: &JsObject, context: &mut Context) -> JsResult<()> {
        self.steps += 1;
        if self.steps > MAX_WALK_STEPS {
            return Err(type_error("the realm DOM tree exceeds the walk cap"));
        }
        if self.stack.last().is_some_and(|top| *child == top.realm) {
            return Err(type_error("the realm DOM tree carries a self-loop child"));
        }
        let state = node_state(child, context)?;
        let kind = state_kind(&state, context)?;
        if kind == KIND_ELEMENT {
            self.open_element(child, context)
        } else if kind == KIND_TEXT {
            let data = state_text(&state, context)?;
            self.signature.push_str(&text_token(&data));
            self.stack
                .last_mut()
                .expect("a child visit implies an open frame")
                .children
                .push(Node::Text(Text { text: data }));
            Ok(())
        } else {
            Err(type_error(
                "the realm DOM tree carries a node the snapshot cannot mirror",
            ))
        }
    }

    /// Closes the top frame: emits the close token and attaches the
    /// finished element to its parent (or the document level). `false`
    /// when the stack was already empty (the caller stops).
    fn close_top(&mut self) -> bool {
        let Some(frame) = self.stack.pop() else {
            return false;
        };
        self.signature.push_str(&close_token(&frame.tag));
        let node = Node::Element(Element {
            name: frame.tag,
            id: frame.id,
            attributes: frame.attributes,
            children: frame.children,
        });
        match self.stack.last_mut() {
            Some(parent) => parent.children.push(node),
            None => self.doc_children.push(node),
        }
        true
    }

    /// Finishes the walk: the document, the captured element map, and the
    /// canonical signature.
    fn finish(self) -> (Document, HashMap<usize, JsObject>, String) {
        (
            Document {
                children: self.doc_children,
            },
            self.map,
            self.signature,
        )
    }
}

/// Reads the element's attributes in realm key order (string keys keep
/// their insertion order; index-shaped keys ride as their decimal form —
/// the HTML name-production class; symbols never ride as attribute
/// names). Fail-closed on a non-string value (the D56 class).
fn read_attributes(state: &JsObject, context: &mut Context) -> JsResult<Vec<Attribute>> {
    let attrs = state_attrs(state, context)?;
    let mut attributes = Vec::new();
    for key in attrs.own_property_keys(context)? {
        let name = match key {
            PropertyKey::String(text) => text.to_std_string_lossy(),
            PropertyKey::Index(index) => index.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        let value = attrs.get(JsString::from(name.as_str()), context)?;
        if !value.is_string() {
            return Err(type_error("the element attributes are malformed"));
        }
        let value = value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        attributes.push(Attribute { name, value });
    }
    Ok(attributes)
}

/// The signature's open token: the length-prefixed tag + the
/// length-prefixed attribute pairs (injective regardless of the content's
/// separator bytes).
fn open_token(tag: &str, attributes: &[Attribute]) -> String {
    let mut out = String::from("<");
    out.push_str(&tag.len().to_string());
    out.push(':');
    out.push_str(tag);
    for attribute in attributes {
        out.push('(');
        out.push_str(&attribute.name.len().to_string());
        out.push(':');
        out.push_str(&attribute.name);
        out.push('=');
        out.push_str(&attribute.value.len().to_string());
        out.push(':');
        out.push_str(&attribute.value);
        out.push(')');
    }
    out.push('>');
    out
}

/// The signature's close token (the length-prefixed tag).
fn close_token(tag: &str) -> String {
    format!("</{}:{}>", tag.len(), tag)
}

/// The signature's text token (the length-prefixed data — injective
/// regardless of the text's bytes).
fn text_token(text: &str) -> String {
    format!("#{}:{}", text.len(), text)
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, ScriptValue};
    use rowser_dom::{Document, Node, parse};

    /// Evaluates `source` on the engine, expecting a [`ScriptValue`].
    fn eval(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(source)
            .unwrap_or_else(|error| panic!("valid source expected: {error:?}"))
    }

    /// The snapshot's `body` element's child list (the layout-root content).
    fn body_children(snapshot_document: &Document) -> Vec<&Node> {
        match snapshot_document.children.first() {
            Some(Node::Element(body)) => body.children.iter().collect(),
            other => panic!("the snapshot document must carry a body element, got {other:?}"),
        }
    }

    #[test]
    fn should_snapshot_a_hydrated_page_verbatim() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = parse(
            "<!DOCTYPE html><html><head><title>T</title></head>\
             <body><div id=\"main\" class=\"box\"><p>Hello</p></div></body></html>",
        );
        engine.hydrate(&document).expect("the page hydrates");
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        let children = body_children(&snapshot.document);
        assert_eq!(children.len(), 1, "the body's single div mirrors back");
        let Node::Element(div) = children[0] else {
            panic!("the body's child must be an element")
        };
        assert_eq!(
            div.name, "div",
            "the tag lowercases back to the HTML convention"
        );
        assert_eq!(
            div.id, 1,
            "the body wrapper consumes id 0 and the ids run in document order"
        );
        assert_eq!(
            div.attributes
                .iter()
                .map(|a| (a.name.as_str(), a.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("id", "main"), ("class", "box")],
            "the attributes ride in insertion order"
        );
        let Node::Element(p) = &div.children[0] else {
            panic!("the div's child must be an element")
        };
        assert_eq!(p.name, "p");
        assert_eq!(p.id, 2, "the ids run in document order");
        assert_eq!(
            p.children
                .iter()
                .map(|c| match c {
                    Node::Text(t) => t.text.clone(),
                    other => panic!("expected text, got {other:?}"),
                })
                .collect::<Vec<_>>(),
            vec!["Hello".to_owned()],
            "the text nodes mirror back verbatim"
        );
        // The head never lands (the D59 convention) and the signature is
        // stable across snapshots of an unchanged realm.
        let again = engine
            .document_snapshot()
            .expect("the second snapshot builds");
        assert_eq!(
            again.signature, snapshot.signature,
            "an unchanged realm snapshots to the same signature"
        );
    }

    #[test]
    fn should_snapshot_content_a_script_appends() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p id=\"p\">ab</p></body>"))
            .expect("hydrates");
        eval(
            &mut engine,
            "var d = document.createElement('div'); \
             d.textContent = 'cd'; \
             document.body.appendChild(d);",
        );
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        let children = body_children(&snapshot.document);
        assert_eq!(children.len(), 2, "the appended div joins the body");
        let Node::Element(div) = children[1] else {
            panic!("the appended child must be an element")
        };
        assert_eq!(div.name, "div");
        assert_eq!(
            div.id, 2,
            "the appended element takes the next document-order id"
        );
        assert_eq!(div.children.len(), 1);
    }

    #[test]
    fn should_snapshot_attribute_writes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p id=\"p\">ab</p></body>"))
            .expect("hydrates");
        eval(
            &mut engine,
            "var p = document.getElementById('p'); \
             p.setAttribute('data-x', '1'); \
             p.removeAttribute('id');",
        );
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        let children = body_children(&snapshot.document);
        let Node::Element(p) = children[0] else {
            panic!("expected the p element")
        };
        assert_eq!(
            p.attributes
                .iter()
                .map(|a| (a.name.as_str(), a.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("data-x", "1")],
            "the set attribute rides and the removed one is gone"
        );
    }

    #[test]
    fn should_snapshot_text_content_writes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p id=\"p\">ab</p></body>"))
            .expect("hydrates");
        eval(
            &mut engine,
            "document.getElementById('p').textContent = 'zz';",
        );
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        let children = body_children(&snapshot.document);
        let Node::Element(p) = children[0] else {
            panic!("expected the p element")
        };
        assert_eq!(p.children.len(), 1, "the setter replaced the children");
        match &p.children[0] {
            Node::Text(text) => assert_eq!(text.text, "zz"),
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn should_snapshot_class_list_writes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p id=\"p\" class=\"a\">ab</p></body>"))
            .expect("hydrates");
        eval(
            &mut engine,
            "var p = document.getElementById('p'); \
             p.classList.add('b'); \
             p.classList.remove('a');",
        );
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        let children = body_children(&snapshot.document);
        let Node::Element(p) = children[0] else {
            panic!("expected the p element")
        };
        assert_eq!(
            p.attributes
                .iter()
                .find(|a| a.name == "class")
                .map(|a| a.value.as_str()),
            Some("b"),
            "the classList writes ride the reflected class attribute"
        );
    }

    #[test]
    fn should_change_the_signature_when_the_realm_mutates() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p id=\"p\">ab</p></body>"))
            .expect("hydrates");
        let baseline = engine
            .realm_signature()
            .expect("the baseline signature reads");
        assert_eq!(
            engine.realm_signature().expect("reads again"),
            baseline,
            "an unchanged realm keeps its signature"
        );
        // One mutation per class moves the signature.
        eval(
            &mut engine,
            "document.body.appendChild(document.createTextNode('x'));",
        );
        assert_ne!(
            engine.realm_signature().expect("reads"),
            baseline,
            "an append moves the signature"
        );
        eval(
            &mut engine,
            "document.getElementById('p').setAttribute('data-x', '1');",
        );
        let after_attr = engine.realm_signature().expect("reads");
        assert_ne!(
            after_attr, baseline,
            "an attribute write moves the signature"
        );
        eval(
            &mut engine,
            "document.getElementById('p').textContent = 'q';",
        );
        assert_ne!(
            engine.realm_signature().expect("reads"),
            after_attr,
            "a text write moves the signature"
        );
        // A detached node never rides the signature.
        let detached = engine.realm_signature().expect("reads");
        eval(&mut engine, "document.createElement('div');");
        assert_eq!(
            engine.realm_signature().expect("reads"),
            detached,
            "a node never attached to the body stays out of the snapshot"
        );
    }

    #[test]
    fn should_commit_the_snapshot_element_map_for_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&parse("<body></body>")).expect("hydrates");
        eval(
            &mut engine,
            "var b = document.createElement('button'); \
             b.addEventListener('click', function () { window.__hits = (window.__hits || 0) + 1; }); \
             document.body.appendChild(b);",
        );
        let snapshot = engine.document_snapshot().expect("the realm snapshots");
        // The appended button carries the next document-order id; committing
        // the snapshot's element map lets the dispatch resolve it.
        let children = body_children(&snapshot.document);
        let Node::Element(button) = &children[0] else {
            panic!("expected the button element")
        };
        assert_eq!(button.id, 1);
        engine
            .commit_realm_snapshot()
            .expect("the commit installs the pending map");
        assert!(
            engine
                .dispatch_click(button.id)
                .expect("the dispatch resolves"),
            "the committed map resolves the appended element's identity"
        );
        assert_eq!(
            eval(&mut engine, "window.__hits"),
            ScriptValue::Number(1.0),
            "the dispatched listener ran"
        );
    }

    #[test]
    fn should_fail_closed_when_committing_without_a_snapshot() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .commit_realm_snapshot()
            .expect_err("the commit without a pending snapshot fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_the_realm_document_is_tampered_away() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine.hydrate(&parse("<p>x</p>")).expect("hydrates");
        engine
            .evaluate("document = 42;")
            .expect("valid source evaluates");
        let error = engine
            .realm_signature()
            .expect_err("a replaced document fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
        let error = engine
            .document_snapshot()
            .expect_err("the snapshot fails closed too");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_self_loop_child() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .hydrate(&parse("<body><p>x</p></body>"))
            .expect("hydrates");
        // The hidden state is tamperable by page script (the D56 class):
        // a node pushed onto its own kids list is a self-loop — the walker
        // fails closed immediately instead of cycling to the cap.
        eval(
            &mut engine,
            "document.body.__rowser_script_dom.kids.push(document.body);",
        );
        let error = engine
            .document_snapshot()
            .expect_err("the self-loop fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine failure, got {error:?}"
        );
    }
}
