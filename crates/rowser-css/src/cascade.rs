//! Cascade: ordering matched rules and resolving per-property winners
//! (leg 14, D33).
//!
//! v0 cascade model: a rule applies to an element when any of its
//! selectors matches; the rule's specificity is the maximum over its
//! matching selectors. Declarations are ordered `(importance, specificity,
//! source index)` ascending (weakest → strongest): a `!important`
//! declaration outranks every normal one regardless of specificity (leg 79,
//! D87), then higher specificity, then later source order; within that
//! order the *last* declaration for a property wins. The inline `style`
//! attribute declarations join as their own tier between the author normal
//! and author important tiers (leg 80, D88 — [`resolved_declarations_with_inline`]).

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
    resolved_declarations_with_inline(element, ancestors, stylesheet, &[])
}

/// Resolves the cascade including the element's inline `style` attribute
/// declarations (leg 80, D88). The merged order (weakest → strongest) is
/// sheet normal, inline normal, sheet important, inline important: an
/// inline normal declaration outranks every author normal one regardless
/// of specificity, an author `!important` declaration outranks an inline
/// normal one, and an inline `!important` declaration outranks an author
/// important one (the browser's style-attribute rules). Sheet declarations
/// keep the (specificity, source) order within their tier; inline
/// declarations keep source order (the style attribute carries no
/// selectors). Properties are ordered by first appearance in the merged
/// order; per property the last declaration wins.
#[must_use]
pub fn resolved_declarations_with_inline(
    element: &Element,
    ancestors: &[&Element],
    stylesheet: &Stylesheet,
    inline: &[Declaration],
) -> Vec<Declaration> {
    // `matched_declarations` already orders sheet declarations by
    // (importance, specificity, source index); the stable partition splits
    // them into the two importance tiers, preserving each tier's order.
    let sheet = matched_declarations(element, ancestors, stylesheet);
    let (sheet_normal, sheet_important): (Vec<_>, Vec<_>) = sheet
        .into_iter()
        .partition(|declaration| !declaration.important);
    let (inline_normal, inline_important): (Vec<_>, Vec<_>) = inline
        .iter()
        .partition(|declaration| !declaration.important);
    let ordered = sheet_normal
        .into_iter()
        .chain(inline_normal)
        .chain(sheet_important)
        .chain(inline_important);
    let mut resolved: Vec<Declaration> = Vec::new();
    for declaration in ordered {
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
    use crate::parser::{parse, parse_declaration_list};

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

    // --- The inline style tier (leg 80, D88) ---------------------------------

    #[test]
    fn should_let_an_inline_normal_declaration_win_over_a_more_specific_sheet_one() {
        // .x (0,1,0) beats p (0,0,1) among sheet declarations, but the
        // inline `style` attribute outranks every author normal one.
        let sheet = parse("p { color: red } .x { color: blue }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(resolved_names(&resolved), vec![("color", "green")]);
    }

    #[test]
    fn should_let_a_sheet_important_declaration_win_over_an_inline_normal_one() {
        let sheet = parse("p { color: red !important }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(resolved_names(&resolved), vec![("color", "red")]);
    }

    #[test]
    fn should_let_an_inline_important_declaration_win_over_a_sheet_important_one() {
        let sheet = parse("p { color: red !important }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green !important");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(resolved_names(&resolved), vec![("color", "green")]);
    }

    #[test]
    fn should_merge_inline_declarations_with_sheet_declarations() {
        // The sheet's `margin` and the inline `color` resolve together;
        // the property order is first appearance in the merged cascade
        // order (sheet declarations first).
        let sheet = parse("p { margin: 0 }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(
            resolved_names(&resolved),
            vec![("margin", "0"), ("color", "green")]
        );
    }

    #[test]
    fn should_let_a_later_inline_declaration_win_on_a_property_tie() {
        // The style attribute carries no selectors: within its tier the
        // source order breaks the tie.
        let sheet = parse("p { margin: 0 }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green; color: blue");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(
            resolved_names(&resolved),
            vec![("margin", "0"), ("color", "blue")]
        );
    }

    #[test]
    fn should_order_inline_important_after_inline_normal_and_sheet_declarations() {
        // The merged tier order: sheet normal, inline normal, then the
        // important tier (sheet important before inline important).
        let sheet = parse("p { margin: 0 }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let inline = parse_declaration_list("color: green !important; padding: 1px");
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &inline);
        assert_eq!(
            resolved_names(&resolved),
            vec![("margin", "0"), ("padding", "1px"), ("color", "green")]
        );
    }

    #[test]
    fn should_resolve_sheet_only_with_an_empty_inline_list() {
        let sheet = parse("p { color: red } .x { color: blue }");
        let element = fixture();
        let ancestors: Vec<&Element> = Vec::new();
        let resolved = resolved_declarations_with_inline(&element, &ancestors, &sheet, &[]);
        assert_eq!(resolved_names(&resolved), vec![("color", "blue")]);
    }
}
