//! DOM node types (Phase 2, leg 13; docs/decisions.md D32).
//!
//! Pure data: nodes own their children (no parent pointers, no interior
//! mutability) so the tree is trivially inspectable and diffable in tests.
//! Mutations and observers attach on top of this shape when the DOM API work
//! lands. Names are ASCII-lowercased by the parser (HTML semantics);
//! attribute values keep their source case after character-reference
//! decoding.

/// A parsed HTML document: the top-level node list.
///
/// The doctype, comments, and any top-level elements/text appear here in
/// source order. v0 does not synthesize `html`/`head`/`body` wrappers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    /// Top-level nodes, in source order.
    pub children: Vec<Node>,
}

/// One node of the DOM tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// A `<!DOCTYPE ...>` declaration.
    Doctype(Doctype),
    /// A `<!-- ... -->` comment.
    Comment(Comment),
    /// A run of character data (character references already decoded).
    Text(Text),
    /// An element with its attributes and children.
    Element(Element),
}

impl Node {
    /// Borrows this node as an [`Element`], or `None` for other node kinds.
    #[must_use]
    pub const fn as_element(&self) -> Option<&Element> {
        match self {
            Node::Element(element) => Some(element),
            _ => None,
        }
    }
}

/// A `<!DOCTYPE ...>` declaration (v0 keeps the name only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doctype {
    /// The doctype name, ASCII-lowercased (`html` for `<!DOCTYPE html>`).
    pub name: String,
}

/// A `<!-- ... -->` comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    /// The comment text, verbatim between the markers.
    pub text: String,
}

/// A run of character data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    /// The text with character references decoded; source whitespace kept
    /// verbatim (normalization is a layout/CSS concern).
    pub text: String,
}

/// An element: lowercased name, attributes, and child nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// The tag name, ASCII-lowercased by the parser.
    pub name: String,
    /// The element's stable document-order id, assigned by the tree builder
    /// at start-tag time (D60): the identity token the layout run identity
    /// and the script-side hydration element map agree on. Unique within
    /// one parse; hand-built documents assign ids by convention (tests use
    /// 0 — ids only matter for parsed trees).
    pub id: usize,
    /// Attributes in source order; duplicate names are dropped by the tree
    /// builder (first occurrence wins).
    pub attributes: Vec<Attribute>,
    /// Child nodes in source order.
    pub children: Vec<Node>,
}

impl Element {
    /// Looks up an attribute by name (ASCII case-sensitive; names are
    /// lowercased at parse time).
    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attr| attr.name == name)
            .map(|attr| attr.value.as_str())
    }

    /// Returns the element's child text nodes concatenated (character
    /// references already decoded), in source order.
    ///
    /// Convenience for quick assertions and early text-only rendering; the
    /// full text-extraction semantics (whitespace handling) land with layout.
    #[must_use]
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for child in &self.children {
            if let Node::Text(text) = child {
                out.push_str(&text.text);
            }
        }
        out
    }
}

/// One attribute: lowercased name and decoded value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// The attribute name, ASCII-lowercased by the parser.
    pub name: String,
    /// The attribute value with character references decoded; empty for
    /// valueless attributes (`<input disabled>`).
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_expose_element_children_and_attributes() {
        let element = Element {
            name: "div".to_owned(),
            id: 0,
            attributes: vec![Attribute {
                name: "id".to_owned(),
                value: "main".to_owned(),
            }],
            children: vec![Node::Text(Text {
                text: "hi".to_owned(),
            })],
        };
        assert_eq!(element.attribute("id"), Some("main"));
        assert_eq!(element.attribute("nope"), None);
        assert_eq!(element.text_content(), "hi");
    }

    #[test]
    fn should_concatenate_only_text_children_in_text_content() {
        let element = Element {
            name: "p".to_owned(),
            id: 0,
            attributes: Vec::new(),
            children: vec![
                Node::Text(Text {
                    text: "a".to_owned(),
                }),
                Node::Comment(Comment {
                    text: "c".to_owned(),
                }),
                Node::Text(Text {
                    text: "b".to_owned(),
                }),
            ],
        };
        assert_eq!(element.text_content(), "ab");
    }

    #[test]
    fn should_borrow_element_variants_only() {
        let element = Element {
            name: "span".to_owned(),
            id: 0,
            attributes: Vec::new(),
            children: Vec::new(),
        };
        assert!(Node::Element(element.clone()).as_element().is_some());
        assert!(
            Node::Text(Text {
                text: String::new()
            })
            .as_element()
            .is_none()
        );
        assert!(
            Node::Comment(Comment {
                text: String::new()
            })
            .as_element()
            .is_none()
        );
        assert!(
            Node::Doctype(Doctype {
                name: String::new()
            })
            .as_element()
            .is_none()
        );
    }

    #[test]
    fn should_default_to_an_empty_document() {
        assert!(Document::default().children.is_empty());
    }
}
