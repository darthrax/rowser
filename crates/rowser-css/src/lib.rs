//! CSS parsing, selector matching, and cascade: Phase 2's style layer, all
//! Tier C (our code, docs/decisions.md D2; plan §2 crate table: "CSS parser,
//! selector matching, cascade, style").
//!
//! v0 slice (leg 14, D33): an infallible [`parse`] turning CSS text into a
//! [`Stylesheet`] of qualified rules, a selector model (type/class/id/
//! universal, descendant/child combinators, comma lists) with specificity,
//! top-down matching over [`rowser_dom`] trees, cascade resolution
//! (importance, then specificity, then source order — the `!important`
//! flag lands at leg 79, D87; the inline `style` attribute tier lands at
//! leg 80, D88), [`parse_declaration_list`] for inline style values, and
//! [`stylesheet_from_document`] extracting `<style>` elements from a
//! parsed DOM.
//!
//! Like [`rowser_dom::parse`], parsing is **infallible**: malformed input
//! recovers deterministically (stray braces ignored, unterminated blocks
//! dropped, invalid declarations skipped) instead of failing, matching the
//! engine's "keep rendering what is parseable" posture.
//!
//! Deliberate v0 limits (refinements, not gaps): at-rules are skipped (no
//! `@media` nesting), attribute/pseudo selectors are unsupported (their
//! selectors drop), declaration values stay raw strings (typed lengths/
//! colors land with `rowser-layout`), and `<style>` extraction relies on
//! rowser-dom keeping style content as text (no RAWTEXT yet, D32).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 2).

mod cascade;
mod document;
mod matching;
mod parser;
mod selector;

pub use cascade::{matched_declarations, resolved_declarations, resolved_declarations_with_inline};
pub use document::stylesheet_from_document;
pub use matching::{collect_matches, matches};
pub use parser::{Declaration, Rule, Stylesheet, parse, parse_declaration_list};
pub use selector::{
    Combinator, CompoundSelector, Selector, SelectorPart, SimpleSelector, parse_selector_list,
};
