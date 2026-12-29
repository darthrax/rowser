//! Selector matching over [`rowser_dom`] trees (leg 14, D33).
//!
//! The DOM has no parent pointers (D32), so combinators are resolved
//! top-down: [`collect_matches`] walks the tree carrying an ancestor stack,
//! and [`matches`] tests a selector against an element plus its ancestor
//! chain (outermost first, excluding the element itself). Matching is
//! right-to-left: the last compound must match the element, then each
//! combinator walks the chain backwards.

use rowser_dom::{Document, Element, Node};

use crate::selector::{Combinator, CompoundSelector, Selector, SelectorPart, SimpleSelector};

/// Tests whether `element` matches `selector`, given the element's ancestor
/// chain (outermost first, not including the element itself).
#[must_use]
pub fn matches(element: &Element, ancestors: &[&Element], selector: &Selector) -> bool {
    match_parts(&selector.parts, element, ancestors)
}

/// Collects every element of `document` matching `selector`, in document
/// order (pre-order).
#[must_use]
pub fn collect_matches<'d>(document: &'d Document, selector: &Selector) -> Vec<&'d Element> {
    let mut out = Vec::new();
    let mut ancestors = Vec::new();
    collect_in_nodes(&document.children, &mut ancestors, selector, &mut out);
    out
}

/// Tests one compound selector against one element: every simple selector
/// must match.
fn compound_matches(compound: &CompoundSelector, element: &Element) -> bool {
    compound.simples.iter().all(|simple| match simple {
        SimpleSelector::Universal => true,
        SimpleSelector::Type(name) => element.name == *name,
        SimpleSelector::Class(class) => element
            .attribute("class")
            .is_some_and(|value| value.split_whitespace().any(|token| token == class)),
        SimpleSelector::Id(id) => element.attribute("id") == Some(id.as_str()),
    })
}

/// Right-to-left combinator resolution: the last compound matches
/// `element`, then each combinator walks the ancestor chain backwards.
fn match_parts(parts: &[SelectorPart], element: &Element, ancestors: &[&Element]) -> bool {
    let Some((last, prefix)) = parts.split_last() else {
        return false;
    };
    if !compound_matches(&last.compound, element) {
        return false;
    }
    let Some(combinator) = last.combinator else {
        // First (and only) part: nothing left to match.
        return true;
    };
    match combinator {
        Combinator::Child => {
            let Some((&parent, rest)) = ancestors.split_last() else {
                return false;
            };
            match_parts(prefix, parent, rest)
        }
        Combinator::Descendant => {
            // The whole prefix matches with its last compound on some
            // ancestor (and the rest of the prefix above that ancestor).
            (0..ancestors.len())
                .rev()
                .any(|index| match_parts(prefix, ancestors[index], &ancestors[..index]))
        }
    }
}

/// Recurses through `nodes` carrying the ancestor stack, collecting
/// matches in document order.
fn collect_in_nodes<'d>(
    nodes: &'d [Node],
    ancestors: &mut Vec<&'d Element>,
    selector: &Selector,
    out: &mut Vec<&'d Element>,
) {
    for node in nodes {
        if let Some(element) = node.as_element() {
            if matches(element, ancestors, selector) {
                out.push(element);
            }
            ancestors.push(element);
            collect_in_nodes(&element.children, ancestors, selector, out);
            ancestors.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_dom::parse;

    fn selector(text: &str) -> Selector {
        let selectors = crate::selector::parse_selector_list(text);
        assert!(!selectors.is_empty(), "test selector {text:?} must parse");
        selectors.into_iter().next().expect("one selector")
    }

    #[test]
    fn should_match_type_selector() {
        let document = parse("<div><p>hi</p></div>");
        let matched = collect_matches(&document, &selector("p"));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "p");
    }

    #[test]
    fn should_match_class_within_whitespace_separated_class_list() {
        let document = parse(r#"<div class="a  b c"><span class="b">x</span></div>"#);
        let matched = collect_matches(&document, &selector(".b"));
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].name, "div");
        assert_eq!(matched[1].name, "span");
    }

    #[test]
    fn should_match_id_selector() {
        let document = parse(r#"<div id="main"><p id="main">x</p></div>"#);
        let matched = collect_matches(&document, &selector("#main"));
        assert_eq!(matched.len(), 2);
    }

    #[test]
    fn should_match_universal_selector() {
        let document = parse("<div><p>hi</p></div>");
        let matched = collect_matches(&document, &selector("*"));
        assert_eq!(matched.len(), 2);
    }

    #[test]
    fn should_not_match_mismatched_type_or_class() {
        let document = parse(r#"<div class="a"><p>x</p></div>"#);
        assert!(collect_matches(&document, &selector("span")).is_empty());
        assert!(collect_matches(&document, &selector(".b")).is_empty());
        assert!(collect_matches(&document, &selector("#nope")).is_empty());
    }

    #[test]
    fn should_match_compound_selectors() {
        let document = parse(r#"<div class="box"><p class="box">x</p><span>x</span></div>"#);
        let matched = collect_matches(&document, &selector("div.box"));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "div");
        let matched = collect_matches(&document, &selector(".box"));
        assert_eq!(matched.len(), 2);
    }

    #[test]
    fn should_match_child_combinator_only_for_direct_parent() {
        // `<span>` (not `<p>`) as the wrapper: rowser-dom auto-closes `<p>`
        // on block-level children (D32), which would restructure the tree.
        let document = parse(
            r#"<div class="row"><div class="cell">a</div><span><div class="cell">b</div></span></div>"#,
        );
        let matched = collect_matches(&document, &selector(".row > .cell"));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].text_content(), "a");
    }

    #[test]
    fn should_match_descendant_combinator_at_any_depth() {
        let document = parse("<div><section><p>deep</p></section></div>");
        let matched = collect_matches(&document, &selector("div p"));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].text_content(), "deep");
    }

    #[test]
    fn should_collect_matches_in_document_order() {
        let document = parse("<div><p>one</p><p>two</p></div><p>three</p>");
        let matched = collect_matches(&document, &selector("p"));
        let texts: Vec<String> = matched
            .iter()
            .map(|e| e.text_content().trim().to_owned())
            .collect();
        assert_eq!(texts, vec!["one", "two", "three"]);
    }

    #[test]
    fn should_not_match_combinators_without_ancestors() {
        let document = parse("<p>x</p>");
        assert!(collect_matches(&document, &selector("div > p")).is_empty());
        assert!(collect_matches(&document, &selector("div p")).is_empty());
    }

    #[test]
    fn should_match_long_combinator_chains() {
        let document = parse("<a><b><c><d>x</d></c></b></a>");
        let matched = collect_matches(&document, &selector("a b c > d"));
        assert_eq!(matched.len(), 1);
        let matched = collect_matches(&document, &selector("a > c d"));
        assert!(matched.is_empty());
    }
}
