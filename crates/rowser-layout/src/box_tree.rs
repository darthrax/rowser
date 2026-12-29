//! Box tree construction: from a [`rowser_dom`] document + [`rowser_css`]
//! stylesheet to the block/inline box tree layout consumes (leg 15, D34).
//!
//! v0 model (D34):
//! - The root is the first `<body>` element; without one, the document's
//!   top-level nodes form a virtual root block. Non-content elements
//!   (`head`, `style`, `script`, `title`, `meta`, `link`, `base`) and
//!   `display: none` subtrees leave the tree.
//! - Element children are either **block boxes** (recursing into their own
//!   [`LayoutBox`]) or **inline content**: contiguous text/inline-element
//!   runs are grouped (CSS anonymous-inline semantics) into
//!   [`BoxChild::Inline`] segment lists with whitespace normalized; `<br>`
//!   ends the current segment (an empty segment is a blank line, so
//!   doubled breaks render as a blank line, per CSS). A whitespace-only
//!   run with no `<br>` normalizes away to nothing.
//! - Styles come from [`crate::style::compute_style`] (cascade + tag
//!   defaults + v0 inheritance). Inline elements are flattened into their
//!   block's inline content (per-inline boxes are a recorded refinement).

use rowser_css::Stylesheet;
use rowser_dom::{Document, Element, Node};

use crate::style::{BoxStyle, Display, compute_style};

/// Elements that never produce boxes (non-content elements, D34). Their
/// `<style>` content still feeds the cascade via `stylesheet_from_document`
/// (D33); everything else here is inert for layout.
const SKIP_TAGS: &[&str] = &["head", "style", "script", "title", "meta", "link", "base"];

/// One box of the layout tree: a computed style plus its ordered content
/// (block boxes and inline groups, in source order).
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBox {
    /// The box's computed style ([`crate::style`]).
    pub style: BoxStyle,
    /// The box's content, in source order.
    pub children: Vec<BoxChild>,
}

/// One content slot of a [`LayoutBox`]: a nested block box, or a group of
/// inline content (whitespace-normalized text, D34).
#[derive(Clone, Debug, PartialEq)]
pub enum BoxChild {
    /// A nested block-level box.
    Block(LayoutBox),
    /// A group of inline content: whitespace-normalized segments split at
    /// `<br>` boundaries (empty segments are blank lines; D34).
    Inline(Vec<String>),
}

/// Builds the layout tree for `document` under `sheet`: the root box is the
/// `<body>` element, or a virtual root block over the document's top-level
/// nodes when no `<body>` exists (D34).
#[must_use]
pub fn build(document: &Document, sheet: &Stylesheet) -> LayoutBox {
    // The parent style for the root only supplies inherited properties
    // (black/16px/normal/no family — the CSS initial values).
    let initial = BoxStyle::default();
    match find_element(&document.children, "body") {
        Some(body) => build_element(body, &initial, sheet, &[]),
        None => {
            let root = BoxStyle {
                display: Display::Block,
                ..BoxStyle::default()
            };
            let mut children = Vec::new();
            process_nodes(&document.children, &root, sheet, &[], &mut children);
            LayoutBox {
                style: root,
                children,
            }
        }
    }
}

/// Pre-order search for the first element with `name` under `nodes`.
fn find_element<'a>(nodes: &'a [Node], name: &str) -> Option<&'a Element> {
    for node in nodes {
        if let Some(element) = node.as_element() {
            if element.name == name {
                return Some(element);
            }
            if let Some(found) = find_element(&element.children, name) {
                return Some(found);
            }
        }
    }
    None
}

/// Builds one element's box: its computed style plus its processed content.
/// `ancestors` is the element chain above this element (matching context,
/// D33).
fn build_element(
    element: &Element,
    parent_style: &BoxStyle,
    sheet: &Stylesheet,
    ancestors: &[&Element],
) -> LayoutBox {
    let style = compute_style(element, ancestors, sheet, parent_style);
    let mut chain: Vec<&Element> = ancestors.to_vec();
    chain.push(element);
    let mut children = Vec::new();
    process_nodes(&element.children, &style, sheet, &chain, &mut children);
    LayoutBox { style, children }
}

/// Walks `nodes` into `out`: block-level elements recurse, text and inline
/// elements accumulate into the current inline group, `<br>` ends the
/// current segment within that group, and `display: none` subtrees drop.
fn process_nodes(
    nodes: &[Node],
    parent_style: &BoxStyle,
    sheet: &Stylesheet,
    ancestors: &[&Element],
    out: &mut Vec<BoxChild>,
) {
    // Accumulated raw parts of the current (not yet segmented) text run,
    // and the br-split segments already closed within the current group.
    let mut parts: Vec<String> = Vec::new();
    let mut group: Vec<String> = Vec::new();
    for node in nodes {
        match node {
            Node::Text(text) => parts.push(text.text.clone()),
            Node::Element(element) => {
                if SKIP_TAGS.contains(&element.name.as_str()) {
                    continue;
                }
                let style = compute_style(element, ancestors, sheet, parent_style);
                match style.display {
                    Display::None => continue,
                    Display::Inline => {
                        if element.name == "br" {
                            // A break closes the current segment (empty
                            // segments are blank lines, D34).
                            group.push(normalize_whitespace(&parts.join("")));
                            parts.clear();
                        } else {
                            parts.push(element.text_content());
                        }
                    }
                    Display::Block | Display::Flex | Display::Grid => {
                        finalize_group(&mut parts, &mut group, out);
                        let child = build_element(element, parent_style, sheet, ancestors);
                        out.push(BoxChild::Block(child));
                    }
                }
            }
            Node::Doctype(_) | Node::Comment(_) => {}
        }
    }
    finalize_group(&mut parts, &mut group, out);
}

/// Closes the current inline group: the trailing parts become the last
/// segment when they carry real content (whitespace-only runs normalize
/// away, D34), and the group emits when it has any segment at all.
fn finalize_group(parts: &mut Vec<String>, group: &mut Vec<String>, out: &mut Vec<BoxChild>) {
    let trailing = normalize_whitespace(&parts.join(""));
    parts.clear();
    if !trailing.is_empty() {
        group.push(trailing);
    }
    if !group.is_empty() {
        out.push(BoxChild::Inline(std::mem::take(group)));
    }
}

/// Collapses whitespace runs to single spaces and trims the ends (the v0
/// `white-space: normal` behavior, D32/D34).
fn normalize_whitespace(text: &str) -> String {
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_dom::parse;
    use rowser_render::Color;

    /// The root's first child as a block box, panicking otherwise.
    fn first_block(root: &LayoutBox) -> &LayoutBox {
        match &root.children[0] {
            BoxChild::Block(block) => block,
            other => panic!("expected a block child, found {other:?}"),
        }
    }

    #[test]
    fn should_root_at_body_and_skip_head_content() {
        let document = parse(
            "<html><head><title>T</title><style>p { color: red }</style></head>\
             <body><p>hi</p></body></html>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        // The root is the body box; the head's title never becomes a box.
        assert_eq!(root.children.len(), 1);
        let p = first_block(&root);
        assert_eq!(
            p.style.color,
            Color::new(255, 0, 0, 255),
            "head <style> still feeds the cascade"
        );
        assert_eq!(p.children.len(), 1);
    }

    #[test]
    fn should_skip_non_content_elements_in_body() {
        let document =
            parse("<body><style>p { margin: 0 }</style><meta charset=\"utf-8\"><p>hi</p></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            1,
            "style/meta leave the tree; only the p remains"
        );
    }

    #[test]
    fn should_keep_block_children_in_source_order() {
        let document = parse("<body><h1>T</h1><p>A</p><div>B</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(root.children.len(), 3);
        for child in &root.children {
            assert!(
                matches!(child, BoxChild::Block(_)),
                "block children stay blocks"
            );
        }
    }

    #[test]
    fn should_group_contiguous_inline_content_with_normalized_whitespace() {
        let document = parse("<body><div>text <span>and</span>   more</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 1);
        match &div.children[0] {
            BoxChild::Inline(segments) => {
                assert_eq!(
                    segments,
                    &["text and more".to_owned()],
                    "inline elements flatten, whitespace collapses"
                );
            }
            other => panic!("expected inline content, found {other:?}"),
        }
    }

    #[test]
    fn should_split_inline_content_at_br() {
        let document = parse("<body><div>a<br>b<br/><br>c</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        // Segments: "a", "b", "" (the doubled break's blank line), "c".
        match &div.children[0] {
            BoxChild::Inline(segments) => {
                assert_eq!(
                    segments,
                    &vec![
                        "a".to_owned(),
                        "b".to_owned(),
                        String::new(),
                        "c".to_owned()
                    ],
                    "<br> ends segments; an empty segment is a blank line"
                );
            }
            other => panic!("expected inline content, found {other:?}"),
        }
    }

    #[test]
    fn should_flush_inline_content_around_block_children() {
        let document = parse("<body><div>text<div>inner</div>tail</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 3, "inline-before, block, inline-after");
        assert!(matches!(&div.children[0], BoxChild::Inline(s) if s == &["text".to_owned()]));
        assert!(matches!(&div.children[1], BoxChild::Block(_)));
        assert!(matches!(&div.children[2], BoxChild::Inline(s) if s == &["tail".to_owned()]));
    }

    #[test]
    fn should_drop_display_none_subtrees() {
        let document = parse(
            "<body><style>.x { display: none }</style><div class=\"x\">text</div><p>kept</p></body>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            1,
            "the display:none div leaves the tree"
        );
        let p = first_block(&root);
        assert!(matches!(p.style.display, crate::style::Display::Block));
    }

    #[test]
    fn should_normalize_whitespace_at_group_boundaries() {
        let document = parse("<body><div>\n  hello   world \n</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 1);
        assert!(
            matches!(&div.children[0], BoxChild::Inline(s) if s == &["hello world".to_owned()])
        );
    }

    #[test]
    fn should_drop_whitespace_only_groups() {
        let document = parse("<body>   \n  </body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert!(
            root.children.is_empty(),
            "whitespace-only body content groups to nothing"
        );
    }

    #[test]
    fn should_inherit_styles_into_child_boxes() {
        let document =
            parse("<body><style>.c { color: green }</style><p class=\"c\">text</p></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let p = first_block(&root);
        assert_eq!(p.style.color, Color::new(0, 128, 0, 255));
    }

    #[test]
    fn should_use_a_virtual_root_without_body() {
        let document = parse("<div>hi</div><p>there</p>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            2,
            "top-level blocks land in the virtual root"
        );
        assert!(matches!(&root.children[0], BoxChild::Block(_)));
    }

    #[test]
    fn should_treat_unknown_tags_as_inline() {
        let document = parse("<body><div><foo>bar</foo></div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 1);
        assert!(matches!(&div.children[0], BoxChild::Inline(s) if s == &["bar".to_owned()]));
    }
}
