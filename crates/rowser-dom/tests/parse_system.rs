//! Boundary tests: the DOM parser over the committed site-smoke fixtures
//! (Phase 2, leg 13; docs/decisions.md D32). Fixtures are embedded at
//! compile time (`include_str!`): no runtime IO, host-independent, and the
//! assertions pin the parse of *real* fixture pages, not just synthetic
//! snippets. Whitespace text nodes are kept verbatim by the parser (v0), so
//! structural assertions filter them with a helper rather than ignoring
//! their existence (one test pins that they are present).

use rowser_dom::{Document, Node};

/// The fixture suite directory (compile-time embed).
macro_rules! fixture {
    ($name:expr) => {
        include_str!(concat!("../../../fixtures/site-smoke/", $name, ".html"))
    };
}

/// Visible children: whitespace-only text nodes filtered out (fixtures are
/// pretty-printed; the parser keeps that whitespace verbatim in v0).
fn visible(document_or_node: &Document) -> Vec<&Node> {
    document_or_node
        .children
        .iter()
        .filter(|node| !matches!(node, Node::Text(text) if text.text.trim().is_empty()))
        .collect()
}

fn visible_in(element: &rowser_dom::Element) -> Vec<&Node> {
    element
        .children
        .iter()
        .filter(|child| !matches!(child, Node::Text(text) if text.text.trim().is_empty()))
        .collect()
}

#[test]
fn should_parse_the_basic_fixture_page() {
    let document = rowser_dom::parse(fixture!("basic"));
    let top = visible(&document);
    assert_eq!(top.len(), 2, "doctype + html element");
    let html = top[1].as_element().expect("html element");
    assert_eq!(html.name, "html");
    assert_eq!(html.attribute("lang"), Some("en"));

    let parts = visible_in(html);
    assert_eq!(parts.len(), 2);
    let head = parts[0].as_element().expect("head");
    let body = parts[1].as_element().expect("body");
    assert_eq!((head.name.as_str(), body.name.as_str()), ("head", "body"));

    let title = visible_in(head)
        .into_iter()
        .find_map(|node| node.as_element().filter(|element| element.name == "title"))
        .expect("title");
    assert_eq!(title.text_content(), "Basic page");

    let body_parts = visible_in(body);
    assert_eq!(body_parts.len(), 2);
    let h1 = body_parts[0].as_element().expect("h1");
    let paragraph = body_parts[1].as_element().expect("p");
    assert_eq!(h1.text_content(), "Basic page");
    assert_eq!(
        paragraph.text_content(),
        "A minimal static page: one heading and one paragraph of body text."
    );
}

#[test]
fn should_parse_the_lists_fixture() {
    let document = rowser_dom::parse(fixture!("lists"));
    let html = visible(&document)[1].as_element().expect("html");
    let body = visible_in(html)
        .into_iter()
        .find(|node| node.as_element().is_some_and(|e| e.name == "body"))
        .and_then(|node| node.as_element())
        .expect("body");
    // (list name, item texts) in source order.
    let lists: Vec<(&str, Vec<String>)> = visible_in(body)
        .iter()
        .filter_map(|node| node.as_element())
        .filter(|element| matches!(element.name.as_str(), "ul" | "ol" | "dl"))
        .map(|element| {
            let items: Vec<String> = visible_in(element)
                .iter()
                .filter_map(|node| node.as_element())
                .map(|item| item.text_content())
                .collect();
            assert!(!items.is_empty(), "{} must have items", element.name);
            (element.name.as_str(), items)
        })
        .collect();
    assert_eq!(
        lists,
        vec![
            ("ul", vec!["alpha".to_string(), "beta".to_string()]),
            ("ol", vec!["first".to_string(), "second".to_string()]),
            ("dl", vec!["term".to_string(), "definition".to_string()]),
        ]
    );
}

#[test]
fn should_preserve_rtl_fixture_text_and_attributes() {
    let document = rowser_dom::parse(fixture!("text-rtl"));
    let html = visible(&document)[1].as_element().expect("html");
    let body = visible_in(html)
        .into_iter()
        .find(|node| node.as_element().is_some_and(|e| e.name == "body"))
        .and_then(|node| node.as_element())
        .expect("body");
    let paragraphs: Vec<&rowser_dom::Element> = visible_in(body)
        .iter()
        .filter_map(|node| node.as_element())
        .filter(|element| element.name == "p")
        .collect();
    assert_eq!(paragraphs.len(), 3);
    assert_eq!(paragraphs[0].attribute("dir"), Some("rtl"));
    assert_eq!(paragraphs[0].attribute("lang"), Some("ar"));
    assert_eq!(paragraphs[0].text_content(), "مرحبا بالعالم");
    assert_eq!(
        paragraphs[1].text_content(),
        "Accents and symbols: café, naïve, «guillemets», — em dash, … ellipsis."
    );
    assert_eq!(paragraphs[2].attribute("dir"), Some("rtl"));
    assert_eq!(paragraphs[2].text_content(), "שלום עולם");
}

#[test]
fn should_keep_pretty_print_whitespace_text_nodes_verbatim() {
    // v0 semantics (D32): the parser does not normalize whitespace; the
    // fixture's indentation becomes whitespace-only text nodes.
    let document = rowser_dom::parse(fixture!("basic"));
    let html = visible(&document)[1].as_element().expect("html");
    let whitespace_runs = html
        .children
        .iter()
        .filter(|node| matches!(node, Node::Text(text) if !text.text.is_empty() && text.text.trim().is_empty()))
        .count();
    assert!(
        whitespace_runs >= 2,
        "expected inter-element whitespace nodes"
    );
}
