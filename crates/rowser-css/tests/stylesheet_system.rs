//! Boundary tests: the CSS layer over the committed site-smoke fixtures
//! (Phase 2, leg 14; docs/decisions.md D33). Fixtures are embedded at
//! compile time (`include_str!`): no runtime IO, host-independent, and the
//! assertions pin parsing, matching, and cascade over *real* fixture
//! pages, not just synthetic snippets.

use rowser_css::{collect_matches, resolved_declarations, stylesheet_from_document};
use rowser_dom::{Document, Element, Node};

/// The fixture suite directory (compile-time embed).
macro_rules! fixture {
    ($name:expr) => {
        include_str!(concat!("../../../fixtures/site-smoke/", $name, ".html"))
    };
}

/// Depth-first search for the first element satisfying `predicate`,
/// returning it together with its ancestor chain (outermost first).
fn find_with_ancestors(
    document: &Document,
    predicate: impl Fn(&Element) -> bool,
) -> Option<(&Element, Vec<&Element>)> {
    fn go<'d>(
        nodes: &'d [Node],
        ancestors: Vec<&'d Element>,
        predicate: &dyn Fn(&Element) -> bool,
    ) -> Option<(&'d Element, Vec<&'d Element>)> {
        for node in nodes {
            if let Some(element) = node.as_element() {
                if predicate(element) {
                    return Some((element, ancestors));
                }
                let mut next = ancestors.clone();
                next.push(element);
                if let Some(found) = go(&element.children, next, predicate) {
                    return Some(found);
                }
            }
        }
        None
    }
    go(&document.children, Vec::new(), &predicate)
}

/// Looks up a declaration's value by property name.
fn value_of<'a>(declarations: &'a [rowser_css::Declaration], name: &str) -> Option<&'a str> {
    declarations
        .iter()
        .find(|declaration| declaration.name == name)
        .map(|declaration| declaration.value.as_str())
}

#[test]
fn styles_fixture_parses_into_three_rules() {
    let document = rowser_dom::parse(fixture!("styles"));
    let sheet = stylesheet_from_document(&document);
    assert_eq!(sheet.rules.len(), 3);
    // body, .box, .highlight in source order.
    assert_eq!(
        sheet.rules[0].selectors[0].parts[0].compound.simples.len(),
        1
    );
    assert_eq!(sheet.rules[2].selectors.len(), 1);
}

#[test]
fn styles_fixture_body_rule_resolves_on_the_body_element() {
    let document = rowser_dom::parse(fixture!("styles"));
    let sheet = stylesheet_from_document(&document);
    let (body, ancestors) =
        find_with_ancestors(&document, |element| element.name == "body").expect("body element");
    let selector = &sheet.rules[0].selectors[0];
    assert_eq!(collect_matches(&document, selector).len(), 1);
    let resolved = resolved_declarations(body, &ancestors, &sheet);
    assert_eq!(value_of(&resolved, "font-family"), Some("sans-serif"));
    assert_eq!(value_of(&resolved, "margin"), Some("0"));
}

#[test]
fn styles_fixture_box_rule_matches_and_resolves_on_the_styled_div() {
    let document = rowser_dom::parse(fixture!("styles"));
    let sheet = stylesheet_from_document(&document);
    let (div, ancestors) = find_with_ancestors(&document, |element| {
        element.name == "div" && element.attribute("class") == Some("box")
    })
    .expect("div.box");
    let selector = &sheet.rules[1].selectors[0];
    let matched = collect_matches(&document, selector);
    assert_eq!(matched.len(), 1);
    assert!(std::ptr::eq(matched[0], div));
    let resolved = resolved_declarations(div, &ancestors, &sheet);
    let values: Vec<(&str, Option<&str>)> = resolved
        .iter()
        .map(|d| (d.name.as_str(), Some(d.value.as_str())))
        .collect();
    assert_eq!(
        values,
        vec![
            ("width", Some("200px")),
            ("padding", Some("10px")),
            ("margin", Some("20px")),
            ("border", Some("2px solid #333")),
            ("background", Some("#eef")),
        ]
    );
}

#[test]
fn styles_fixture_highlight_rule_matches_the_paragraph() {
    let document = rowser_dom::parse(fixture!("styles"));
    let sheet = stylesheet_from_document(&document);
    let (paragraph, ancestors) = find_with_ancestors(&document, |element| {
        element.name == "p" && element.attribute("class") == Some("highlight")
    })
    .expect("p.highlight");
    let selector = &sheet.rules[2].selectors[0];
    assert_eq!(collect_matches(&document, selector).len(), 1);
    let resolved = resolved_declarations(paragraph, &ancestors, &sheet);
    assert_eq!(value_of(&resolved, "color"), Some("#a00"));
    assert_eq!(value_of(&resolved, "font-weight"), Some("bold"));
}

#[test]
fn flex_fixture_child_combinator_matches_only_direct_children() {
    let document = rowser_dom::parse(fixture!("layout-flex"));
    let sheet = stylesheet_from_document(&document);
    assert_eq!(sheet.rules.len(), 2);
    let row_selector = &sheet.rules[0].selectors[0];
    let child_selector = &sheet.rules[1].selectors[0];
    // `.row` matches the container; `.row > div` matches its three
    // children only.
    assert_eq!(collect_matches(&document, row_selector).len(), 1);
    let children = collect_matches(&document, child_selector);
    assert_eq!(children.len(), 3);
    let texts: Vec<String> = children
        .iter()
        .map(|element| element.text_content().trim().to_owned())
        .collect();
    assert_eq!(texts, vec!["one", "two", "three"]);
}

#[test]
fn flex_fixture_resolves_flex_children() {
    let document = rowser_dom::parse(fixture!("layout-flex"));
    let sheet = stylesheet_from_document(&document);
    let child_selector = &sheet.rules[1].selectors[0];
    let children = collect_matches(&document, child_selector);
    let first = children[0];
    // The first child's chain is div.row's chain plus div.row itself.
    let (row, mut ancestors) = find_with_ancestors(&document, |element| {
        element.attribute("class") == Some("row")
    })
    .expect("div.row");
    ancestors.push(row);
    let resolved = resolved_declarations(first, &ancestors, &sheet);
    let values: Vec<(&str, &str)> = resolved
        .iter()
        .map(|d| (d.name.as_str(), d.value.as_str()))
        .collect();
    assert_eq!(
        values,
        vec![("flex", "1"), ("padding", "12px"), ("background", "#ddf")]
    );
}

#[test]
fn basic_fixture_has_no_styles() {
    let document = rowser_dom::parse(fixture!("basic"));
    assert!(stylesheet_from_document(&document).rules.is_empty());
}
