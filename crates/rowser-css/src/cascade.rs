//! Cascade: ordering matched rules and resolving per-property winners
//! (leg 14, D33).
//!
//! v0 cascade model: a rule applies to an element when any of its
//! selectors matches; the rule's specificity is the maximum over its
//! matching selectors. Declarations are ordered `(importance, specificity,
//! source index)` ascending (weakest → strongest): a `!important`
//! declaration outranks every normal one regardless of specificity (leg 79,
//! D87), then higher specificity, then later source order; within that
//! order the *last* declaration for a property wins.

use rowser_dom::Element;

use crate::matching::matches;
use crate::parser::{Declaration, Rule, Stylesheet};
use crate::selector::Selector;

/// Returns the declarations of every rule matching the element, in cascade
/// order (weakest → strongest): `!important` declarations sort after normal
/// ones (leg 79, D87 — importance beats specificity), then specificity
/// ascending, then source order (rule index, then position within the rule).
#[must_use]
pub fn matched_declarations<'a>(
    element: &Element,
    ancestors: &[&Element],
    stylesheet: &'a Stylesheet,
) -> Vec<&'a Declaration> {
    // Two passes (leg 79, D87): order the matched rules by specificity then
    // source order and flatten to declarations (the original cascade order,
    // which keeps each rule's declarations in source order), then **stably**
    // lift the `!important` declarations after the normal ones. The stable
    // sort preserves the specificity/source order within each importance
    // tier, so the final order is (importance, specificity, rule index,
    // declaration position) without a per-declaration composite key.
    let mut matched: Vec<((u32, u32, u32), usize, &Rule)> = Vec::new();
    for (index, rule) in stylesheet.rules.iter().enumerate() {
        if let Some(specificity) = matched_specificity(rule, element, ancestors) {
            matched.push((specificity, index, rule));
        }
    }
    matched.sort_by_key(|(specificity, index, _)| (*specificity, *index));
    let mut declarations: Vec<&Declaration> = matched
        .into_iter()
        .flat_map(|(_, _, rule)| rule.declarations.iter())
        .collect();
    declarations.sort_by_key(|declaration| declaration.important);
    declarations
}

/// Resolves the cascade into one declaration per property: for each
/// property the winning (strongest) declaration's value, with properties
/// ordered by first appearance in cascade order.
#[must_use]
pub fn resolved_declarations(
    element: &Element,
    ancestors: &[&Element],
    stylesheet: &Stylesheet,
) -> Vec<Declaration> {
    let mut resolved: Vec<Declaration> = Vec::new();
    for declaration in matched_declarations(element, ancestors, stylesheet) {
        match resolved
            .iter_mut()
            .position(|existing| existing.name == declaration.name)
        {
            Some(position) => {
                resolved[position].value = declaration.value.clone();
                resolved[position].important = declaration.important;
            }
            None => resolved.push(declaration.clone()),
        }
    }
    resolved
}

/// The specificity a rule contributes when it matches: the maximum over
/// its matching selectors' specificities.
fn matched_specificity(
    rule: &Rule,
    element: &Element,
    ancestors: &[&Element],
) -> Option<(u32, u32, u32)> {
    rule.selectors
        .iter()
        .filter(|selector| matches(element, ancestors, selector))
        .map(Selector::specificity)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    /// A `<p class="x">` element (type/class/id selectors match fine
    /// rootless; combinators need a tree, covered in `matching` and the
    /// system tests).
    fn fixture() -> Element {
        Element {
            name: "p".to_owned(),
            id: 0,
            attributes: vec![rowser_dom::Attribute {
                name: "class".to_owned(),
                value: "x".to_owned(),
            }],
            children: vec![],
        }
    }

    fn matched_names<'a>(declarations: &[&'a Declaration]) -> Vec<(&'a str, &'a str)> {
        declarations
            .iter()
            .map(|d| (d.name.as_str(), d.value.as_str()))
            .collect()
    }

    fn resolved_names(declarations: &[Declaration]) -> Vec<(&str, &str)> {
        declarations
            .iter()
            .map(|d| (d.name.as_str(), d.value.as_str()))
            .collect()
    }

    #[test]
    fn should_order_declarations_by_specificity_then_source_order() {
        let sheet = parse("p { margin: 0 } .x { margin: auto; color: red }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let matched = matched_declarations(&element, &ancestors, &sheet);
        // Weakest first: the type rule, then the class rule.
        assert_eq!(
            matched_names(&matched),
            vec![("margin", "0"), ("margin", "auto"), ("color", "red")]
        );
    }

    #[test]
    fn should_let_higher_specificity_win_per_property() {
        let sheet = parse("p { color: red } .x { color: blue }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "blue")]);
    }

    #[test]
    fn should_break_specificity_ties_by_source_order() {
        let sheet = parse("p { color: red } p { color: green }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "green")]);
    }

    #[test]
    fn should_merge_declarations_from_multiple_matched_rules() {
        let sheet = parse("p { margin: 0 } .x { color: red } #y { padding: 2px }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        // #y does not match; p and .x do.
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(
            resolved_names(&resolved),
            vec![("margin", "0"), ("color", "red")]
        );
    }

    #[test]
    fn should_use_max_specificity_when_several_selectors_of_one_rule_match() {
        // Rule: `p, .x { color: red }` — .x (0,1,0) beats p (0,0,1); the
        // rule must beat `p { color: green }` (0,0,1) written after it.
        let sheet = parse("p { color: green } p, .x { color: red }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "red")]);
    }

    #[test]
    fn should_ignore_rules_that_do_not_match() {
        let sheet = parse("span { color: red } div { margin: 0 }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        assert!(matched_declarations(&element, &ancestors, &sheet).is_empty());
    }

    // --- The `!important` ordering (leg 79, D87) ------------------------------

    #[test]
    fn should_let_an_important_declaration_win_over_a_more_specific_normal_one() {
        // .x (0,1,0) outranks p (0,0,1), but `red` is `!important` and
        // `blue` is normal — importance beats specificity.
        let sheet = parse("p { color: red !important } .x { color: blue }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "red")]);
    }

    #[test]
    fn should_order_important_declarations_by_specificity() {
        // Both `!important`; .x (0,1,0) outranks p (0,0,1) among them.
        let sheet = parse("p { color: red !important } .x { color: blue !important }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "blue")]);
    }

    #[test]
    fn should_let_the_later_important_declaration_win_on_a_specificity_tie() {
        let sheet = parse("p { color: red !important } p { color: blue !important }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(resolved_names(&resolved), vec![("color", "blue")]);
    }

    #[test]
    fn should_resolve_an_important_property_and_normal_ones_together() {
        // The important `color` wins; the normal `margin` resolves on its
        // own (property order = first appearance in cascade order).
        let sheet = parse("p { margin: 0; color: red !important } .x { color: blue }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations(&element, &ancestors, &sheet);
        assert_eq!(
            resolved_names(&resolved),
            vec![("margin", "0"), ("color", "red")]
        );
    }
}
