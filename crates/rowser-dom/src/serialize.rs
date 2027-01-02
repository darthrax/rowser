//! HTML serialization: the DOM tree back to markup (leg 172 — the charter
//! P1 DOM capture noun's pure layer, D180). The inverse walk of the parser
//! at the v0 fidelity: element names + attribute names ride as stored (the
//! parser lowercases them), attribute values and text ride re-encoded (the
//! parser decodes character references at parse time), void elements omit
//! their closing tag (the parser's `VOID_ELEMENTS` set rides as the single
//! source), comments and doctypes ride verbatim, and the tree shape
//! (source order, nesting, attribute order) rides unchanged.
//!
//! Pure tree concern: no engine, no layout, no dependencies. The consumer
//! is the control plane's DOM capture seam (the app's live document tree
//! — the D83 snapshot keeps it realm-fresh across script mutations).

use crate::parser::VOID_ELEMENTS;
use crate::tree::{Comment, Doctype, Document, Element, Node, Text};

impl Document {
    /// Renders the document back to HTML markup (the parser's inverse at
    /// the v0 fidelity — module docs).
    ///
    /// The tree shape rides unchanged (source order, nesting, attribute
    /// order); text and attribute values ride re-encoded (the parser
    /// decodes character references at parse time); void elements omit
    /// their closing tag (the parser's `VOID_ELEMENTS` set rides as the
    /// single source); comments and doctypes ride verbatim.
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_dom::parse;
    ///
    /// let document = parse("<p class=\"x\">a &amp; b</p>");
    /// assert_eq!(document.to_html(), "<p class=\"x\">a &amp; b</p>");
    /// ```
    #[must_use]
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        serialize_nodes(&self.children, &mut out);
        out
    }
}

/// Serializes one node list in source order.
fn serialize_nodes(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Doctype(Doctype { name }) => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                out.push('>');
            }
            Node::Comment(Comment { text }) => {
                out.push_str("<!--");
                out.push_str(text);
                out.push_str("-->");
            }
            Node::Text(Text { text }) => escape_text(text, out),
            Node::Element(element) => serialize_element(element, out),
        }
    }
}

/// Serializes one element: the open tag, the attributes (double-quoted,
/// re-encoded), the children (unless the element is void), and the close
/// tag.
fn serialize_element(element: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&element.name);
    for attribute in &element.attributes {
        out.push(' ');
        out.push_str(&attribute.name);
        out.push_str("=\"");
        escape_attribute(&attribute.value, out);
        out.push('"');
    }
    out.push('>');
    if VOID_ELEMENTS.contains(&element.name.as_str()) {
        return;
    }
    serialize_nodes(&element.children, out);
    out.push_str("</");
    out.push_str(&element.name);
    out.push('>');
}

/// Re-encodes the three structural text characters (the parser decodes
/// character references at parse time; the serializer re-encodes the
/// markup-significant set — `&`, `<`, `>`).
fn escape_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// Re-encodes an attribute value for the double-quoted serialization
/// form (the parser's single-quote and unquoted forms normalize to the
/// double-quoted shape — the value rides decoded, the form rides the
/// serializer's convention).
fn escape_attribute(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::parse;
    use crate::tree::{Attribute, Comment, Doctype, Document, Element, Node, Text};

    #[test]
    fn should_serialize_an_empty_document_to_nothing() {
        assert_eq!(Document::default().to_html(), "");
    }

    #[test]
    fn should_round_trip_a_mixed_document_when_serialized() {
        let document = parse("<!DOCTYPE html><!--note--><div class=\"wrap\">hi</div>tail");
        assert_eq!(
            document.to_html(),
            "<!DOCTYPE html><!--note--><div class=\"wrap\">hi</div>tail"
        );
    }

    #[test]
    fn should_escape_text_when_serialized() {
        let document = parse("<p>a &lt; b &amp; c &gt; d</p>");
        assert_eq!(document.to_html(), "<p>a &lt; b &amp; c &gt; d</p>");
    }

    #[test]
    fn should_escape_attribute_values_when_serialized() {
        let document = parse("<a href=\"x?q=1&amp;r=2\" title='say \"hi\"'>link</a>");
        assert_eq!(
            document.to_html(),
            "<a href=\"x?q=1&amp;r=2\" title=\"say &quot;hi&quot;\">link</a>"
        );
    }

    #[test]
    fn should_omit_closing_tags_for_void_elements_when_serialized() {
        let document = parse("<div>one<br>two<img src=\"a.png\"></div>");
        assert_eq!(
            document.to_html(),
            "<div>one<br>two<img src=\"a.png\"></div>"
        );
    }

    #[test]
    fn should_serialize_valueless_attributes_as_empty_strings() {
        let document = parse("<input disabled>");
        assert_eq!(document.to_html(), "<input disabled=\"\">");
    }

    #[test]
    fn should_serialize_a_hand_built_tree_without_the_parser() {
        let document = Document {
            children: vec![
                Node::Doctype(Doctype {
                    name: "html".to_owned(),
                }),
                Node::Element(Element {
                    name: "div".to_owned(),
                    id: 0,
                    attributes: vec![Attribute {
                        name: "id".to_owned(),
                        value: "main".to_owned(),
                    }],
                    children: vec![
                        Node::Comment(Comment {
                            text: "c".to_owned(),
                        }),
                        Node::Text(Text {
                            text: "a<b".to_owned(),
                        }),
                    ],
                }),
            ],
        };
        assert_eq!(
            document.to_html(),
            "<!DOCTYPE html><div id=\"main\"><!--c-->a&lt;b</div>"
        );
    }

    #[test]
    fn should_serialize_idempotently_when_round_tripped_twice() {
        let source = "<!DOCTYPE html><p class='x'>a &amp; b < b</p><br><input disabled>";
        let once = parse(source).to_html();
        let twice = parse(&once).to_html();
        assert_eq!(once, twice);
    }
}
