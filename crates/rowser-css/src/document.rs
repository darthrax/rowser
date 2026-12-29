//! `<style>` extraction: from a parsed DOM to a [`Stylesheet`] (leg 14,
//! D33).
//!
//! Walks the document in source order, concatenates the text of every
//! `style` element (separator: newline), and parses the result. This relies
//! on rowser-dom v0 keeping style content as plain text — there is no
//! RAWTEXT handling yet (D32), so CSS containing `<` would misparse; the
//! fixture suite's stylesheets do not.

use rowser_dom::{Document, Node};

use crate::parser::{Stylesheet, parse};

/// Collects the text of every `<style>` element in `document` (source
/// order, newline-separated) and parses it as a [`Stylesheet`].
///
/// # Examples
///
/// ```
/// let document = rowser_dom::parse("<style>p { color: red }</style><p>hi</p>");
/// let sheet = rowser_css::stylesheet_from_document(&document);
/// assert_eq!(sheet.rules.len(), 1);
/// assert_eq!(sheet.rules[0].declarations[0].name, "color");
/// ```
#[must_use]
pub fn stylesheet_from_document(document: &Document) -> Stylesheet {
    let mut css = String::new();
    collect_style_text(&document.children, &mut css);
    parse(&css)
}

/// Appends the text content of every `style` element under `nodes` (depth
/// first, source order) to `css`.
fn collect_style_text(nodes: &[Node], css: &mut String) {
    for node in nodes {
        if let Some(element) = node.as_element() {
            if element.name == "style" {
                css.push_str(&element.text_content());
                css.push('\n');
            }
            collect_style_text(&element.children, css);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_dom::parse;

    #[test]
    fn should_collect_style_elements_in_document_order() {
        let document = parse(
            "<html><head><style>p { color: red }</style></head><body><style>div { margin: 0 }</style></body></html>",
        );
        let sheet = stylesheet_from_document(&document);
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations[0].value, "red");
        assert_eq!(sheet.rules[1].declarations[0].value, "0");
    }

    #[test]
    fn should_return_an_empty_stylesheet_without_style_elements() {
        let document = parse("<html><body><p>hi</p></body></html>");
        assert!(stylesheet_from_document(&document).rules.is_empty());
    }

    #[test]
    fn should_keep_style_text_verbatim_including_comments() {
        let document = parse("<style>/* c */ p { color: red } /* d */</style>");
        let sheet = stylesheet_from_document(&document);
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations[0].value, "red");
    }
}
