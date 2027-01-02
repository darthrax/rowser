//! HTML parsing and the DOM tree: Phase 2's foundation, all Tier C (our
//! code, docs/decisions.md D2; plan §2 crate table: "HTML parser, DOM tree,
//! mutations, observers").
//!
//! v0 slice (leg 13, D32): a WHATWG-inspired HTML tokenizer over a practical
//! subset plus an error-recovering tree builder. The parser is **infallible**
//! — malformed input recovers deterministically (stray end tags ignored,
//! unterminated constructs consumed to the next boundary) instead of failing,
//! matching the engine's "keep rendering what is parseable" posture.
//!
//! # Crate layout
//!
//! - [`tree`]: the DOM node types ([`Document`], [`Node`], [`Element`],
//!   [`Attribute`], [`Text`], [`Comment`], [`Doctype`]) — pure data, owned by
//!   parents, no parent pointers in v0.
//! - [`tokenizer`]: the HTML tokenizer (tags, attributes, comments, doctype,
//!   text, character references) emitting [`Token`]s.
//! - [`parse`]: the tree builder turning a token stream into a [`Document`]
//!   (void elements, `<p>` auto-closing, end-tag pop-through).
//!
//! Deliberate v0 limits (refinements, not gaps): no synthesized
//! `html`/`head`/`body` (fixtures are well-formed; synthesis lands with the
//! full tree-construction pass), no `<li>`/`<dt>`/`<dd>` auto-closing, no
//! foreign content (SVG/MathML), a minimal named character-reference set, and
//! no whitespace normalization (a layout/CSS concern).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 2).

mod parser;
mod serialize;
mod tokenizer;
mod tree;

pub use parser::parse;
pub use tokenizer::{Token, tokenize};
pub use tree::{Attribute, Comment, Doctype, Document, Element, Node, Text};
