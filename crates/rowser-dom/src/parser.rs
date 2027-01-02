//! Tree builder: token stream → [`Document`] (Phase 2, leg 13;
//! docs/decisions.md D32).
//!
//! A stack-of-open-elements builder over the v0 subset: void elements are
//! appended without pushing, `<p>` auto-closes when a block-level start tag
//! opens (the spec's "close a p element" list), end tags pop through
//! implicitly opened elements down to their match (stray end tags ignored),
//! and everything else appends to the current node. Duplicate attribute
//! names are dropped first-wins. At EOF, implicitly opened elements are
//! closed by finalizing the stack top-down.
//!
//! v0 limits (recorded refinements): no synthesized `html`/`head`/`body`
//! (the fixture suite is well-formed; synthesis lands with the full
//! tree-construction pass), no `<li>`/`<dt>`/`<dd>` auto-closing, no foreign
//! content, and raw-text bodies beyond the tokenizer's v0 subset
//! (`<script>`/`<style>` RAWTEXT + `<textarea>`/`<title>` RCDATA — leg 64,
//! D72; `noscript`/`iframe`/`xmp`/`noembed`/`plaintext` bodies still
//! tokenize as markup).

use crate::tokenizer::{Token, tokenize};
use crate::tree::{Attribute, Comment, Doctype, Document, Element, Node, Text};

/// Parses `html` into a [`Document`] (module docs).
///
/// Infallible: malformed input recovers deterministically (the tokenizer
/// drops/recovers; the tree builder ignores stray end tags and closes
/// implicit elements at EOF). Every element carries a stable document-order
/// id (D60): the tree builder numbers them in start-tag order — the
/// identity token the layout run identity and the hydration element map
/// agree on.
///
/// # Example
///
/// ```
/// # fn main() {
/// use rowser_dom::Node;
/// let doc = rowser_dom::parse("<p>Hello <b>world</b></p>");
/// assert_eq!(doc.children.len(), 1);
/// let p = doc.children[0].as_element().expect("paragraph element");
/// assert_eq!(p.name, "p");
/// assert_eq!(p.children.len(), 2);
/// assert!(matches!(p.children[1], Node::Element(ref e) if e.name == "b"));
/// # }
/// ```
pub fn parse(html: &str) -> Document {
    // Frame 0 is the document root; every other frame is an open element
    // whose node lives in its parent frame's children at `child`.
    let mut stack: Vec<Frame> = vec![Frame {
        name: String::new(),
        parent: 0,
        child: 0,
        children: Vec::new(),
    }];

    // D60: stable document-order element ids, assigned in start-tag order.
    let mut next_id: usize = 0;

    for token in tokenize(html) {
        match token {
            Token::StartTag {
                name, attributes, ..
            } => {
                // Duplicate attribute names: first wins (D32).
                let mut attrs: Vec<Attribute> = Vec::with_capacity(attributes.len());
                for attr in attributes {
                    if !attrs.iter().any(|seen| seen.name == attr.name) {
                        attrs.push(attr);
                    }
                }
                if VOID_ELEMENTS.contains(&name.as_str()) {
                    stack
                        .last_mut()
                        .expect("stack holds the document frame")
                        .children
                        .push(Node::Element(Element {
                            name,
                            id: next_id,
                            attributes: attrs,
                            children: Vec::new(),
                        }));
                    next_id += 1;
                    continue;
                }
                // A block-level start tag auto-closes an open <p>.
                if CLOSES_P.contains(&name.as_str())
                    && stack.len() > 1
                    && stack[stack.len() - 1].name == "p"
                {
                    finalize_top(&mut stack);
                }
                let parent = stack.len() - 1;
                let child = stack[parent].children.len();
                stack[parent].children.push(Node::Element(Element {
                    name: name.clone(),
                    id: next_id,
                    attributes: attrs,
                    children: Vec::new(),
                }));
                next_id += 1;
                stack.push(Frame {
                    name,
                    parent,
                    child,
                    children: Vec::new(),
                });
            }
            Token::EndTag { name } => {
                // Pop through implicitly opened elements down to the match;
                // a stray end tag (no match below the root) is ignored.
                if let Some(match_index) = stack
                    .iter()
                    .rposition(|frame| frame.name == name)
                    .filter(|&index| index > 0)
                {
                    while stack.len() > match_index {
                        finalize_top(&mut stack);
                    }
                }
            }
            Token::Doctype { name } => stack
                .last_mut()
                .expect("stack holds the document frame")
                .children
                .push(Node::Doctype(Doctype { name })),
            Token::Comment { text } => stack
                .last_mut()
                .expect("stack holds the document frame")
                .children
                .push(Node::Comment(Comment { text })),
            Token::Text { text } => stack
                .last_mut()
                .expect("stack holds the document frame")
                .children
                .push(Node::Text(Text { text })),
        }
    }

    // EOF: close every implicitly opened element (top-down), then the
    // document frame's children become the Document.
    while stack.len() > 1 {
        finalize_top(&mut stack);
    }
    let root = stack
        .pop()
        .expect("the document frame is never popped early");
    Document {
        children: root.children,
    }
}

/// One open element (or the document root) on the builder stack.
struct Frame {
    /// The element name ("" for the document root).
    name: String,
    /// Index of the parent frame (0 = document root).
    parent: usize,
    /// Index of this frame's element inside the parent frame's children.
    child: usize,
    /// Children collected while this frame is open.
    children: Vec<Node>,
}

/// Pops the top frame, moving its collected children into its element node.
///
/// Finalization always proceeds top-down, so the parent frame is always
/// still on the stack and the recorded indices are valid by construction.
fn finalize_top(stack: &mut Vec<Frame>) {
    let frame = stack.pop().expect("the stack never empties below frame 0");
    let Frame {
        parent,
        child,
        children,
        ..
    } = frame;
    let slot = stack
        .get_mut(parent)
        .and_then(|frame| frame.children.get_mut(child))
        .expect("frame indices are valid by construction");
    if let Node::Element(element) = slot {
        element.children = children;
    }
}

/// HTML void elements: appended without being pushed on the stack. The
/// serializer rides the same set (the single source — the open/close
/// shapes of a void element cannot drift between the two walks).
pub(crate) const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Start tags that auto-close an open `<p>` (mirrors the WHATWG "in body"
/// p-closing list, kept explicit for readability).
const CLOSES_P: [&str; 32] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "ul",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, attributes: Vec<Attribute>, children: Vec<Node>) -> Node {
        Node::Element(Element {
            name: name.to_owned(),
            // Stamped in document order by `stamped` (the hand-built
            // expectations carry no id noise; the parser's ids are pinned
            // by the dedicated id tests).
            id: 0,
            attributes,
            children,
        })
    }

    /// Stamps document-order ids (0, 1, 2, …) over a hand-built expected
    /// tree — the order `parse` assigns at start-tag time (D60).
    fn stamped(mut nodes: Vec<Node>) -> Vec<Node> {
        let mut next = 0;
        stamp_ids_from(&mut nodes, &mut next);
        nodes
    }

    fn stamp_ids_from(nodes: &mut [Node], next: &mut usize) {
        for node in nodes {
            if let Node::Element(element) = node {
                element.id = *next;
                *next += 1;
                stamp_ids_from(&mut element.children, next);
            }
        }
    }

    fn text(s: &str) -> Node {
        Node::Text(Text { text: s.to_owned() })
    }

    fn attr(name: &str, value: &str) -> Attribute {
        Attribute {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    #[test]
    fn should_build_nested_elements() {
        assert_eq!(
            parse("<div><span>hi</span></div").children,
            stamped(vec![element(
                "div",
                Vec::new(),
                vec![element("span", Vec::new(), vec![text("hi")],)],
            )]),
        );
    }

    #[test]
    fn should_treat_void_elements_as_self_closing() {
        // <br> appends an empty element without breaking the paragraph.
        assert_eq!(
            parse("<p>a<br>b</p>").children,
            stamped(vec![element(
                "p",
                Vec::new(),
                vec![text("a"), element("br", Vec::new(), Vec::new()), text("b")],
            )]),
        );
        // A void element never accumulates children, even with content after.
        assert_eq!(
            parse("<img src=x>after").children,
            stamped(vec![
                element("img", vec![attr("src", "x")], Vec::new()),
                text("after"),
            ]),
        );
    }

    #[test]
    fn should_auto_close_p_when_a_block_element_opens() {
        // Two <p> start tags produce two sibling paragraphs.
        assert_eq!(
            parse("<p>one<p>two").children,
            stamped(vec![
                element("p", Vec::new(), vec![text("one")]),
                element("p", Vec::new(), vec![text("two")]),
            ]),
        );
        // A div also closes the open p.
        assert_eq!(
            parse("<p>a<div>b</div>").children,
            stamped(vec![
                element("p", Vec::new(), vec![text("a")]),
                element("div", Vec::new(), vec![text("b")]),
            ]),
        );
        // Inline content does not close p.
        assert_eq!(
            parse("<p>a<em>b</em></p>").children,
            stamped(vec![element(
                "p",
                Vec::new(),
                vec![text("a"), element("em", Vec::new(), vec![text("b")])],
            )]),
        );
    }

    #[test]
    fn should_pop_through_implicitly_opened_elements_on_end_tag() {
        // </div> closes span and p implicitly (they were left open).
        assert_eq!(
            parse("<div><span><p>x</div>").children,
            stamped(vec![element(
                "div",
                Vec::new(),
                vec![element(
                    "span",
                    Vec::new(),
                    vec![element("p", Vec::new(), vec![text("x")])]
                )],
            )]),
        );
    }

    #[test]
    fn should_ignore_stray_end_tags() {
        // No matching open element: the end tag is ignored, text survives.
        assert_eq!(parse("</div>text").children, vec![text("text")]);
        // Void elements are never on the stack: </br> is ignored.
        assert_eq!(
            parse("<p>a<br></br>b</p>").children,
            stamped(vec![element(
                "p",
                Vec::new(),
                vec![text("a"), element("br", Vec::new(), Vec::new()), text("b")],
            )]),
        );
    }

    #[test]
    fn should_ignore_the_self_closing_flag_for_html_elements() {
        // <div/> keeps the element open (spec behavior; D32).
        assert_eq!(
            parse("<div/>x</div>").children,
            stamped(vec![element("div", Vec::new(), vec![text("x")])]),
        );
        // Void elements are unaffected by the flag.
        assert_eq!(
            parse("<br/>").children,
            stamped(vec![element("br", Vec::new(), Vec::new())])
        );
    }

    #[test]
    fn should_lowercase_element_and_attribute_names() {
        assert_eq!(
            parse("<DIV ID=x><SPAN>").children,
            stamped(vec![element(
                "div",
                vec![attr("id", "x")],
                vec![element("span", Vec::new(), Vec::new())],
            )]),
        );
    }

    #[test]
    fn should_drop_duplicate_attributes_first_wins() {
        assert_eq!(
            parse("<div a=\"1\" b=\"2\" a=\"3\">").children,
            stamped(vec![element(
                "div",
                vec![attr("a", "1"), attr("b", "2")],
                Vec::new()
            )]),
        );
    }

    #[test]
    fn should_build_top_level_doctype_comment_and_text_nodes() {
        assert_eq!(
            parse("<!DOCTYPE html><!-- c -->text").children,
            vec![
                Node::Doctype(Doctype {
                    name: "html".to_owned()
                }),
                Node::Comment(Comment {
                    text: " c ".to_owned()
                }),
                text("text"),
            ],
        );
    }

    #[test]
    fn should_place_nodes_inside_the_open_element() {
        assert_eq!(
            parse("<p><!-- c -->t</p>").children,
            stamped(vec![element(
                "p",
                Vec::new(),
                vec![
                    Node::Comment(Comment {
                        text: " c ".to_owned()
                    }),
                    text("t"),
                ],
            )]),
        );
    }

    #[test]
    fn should_close_implicit_elements_at_eof() {
        // <span> left open: finalized into div at EOF.
        assert_eq!(
            parse("<div><span>x").children,
            stamped(vec![element(
                "div",
                Vec::new(),
                vec![element("span", Vec::new(), vec![text("x")])],
            )]),
        );
    }

    #[test]
    fn should_keep_adjacent_text_runs_as_separate_nodes() {
        // No text merging in v0 (recorded refinement).
        assert_eq!(
            parse("<p>a<!--x-->b</p>").children,
            stamped(vec![element(
                "p",
                Vec::new(),
                vec![
                    text("a"),
                    Node::Comment(Comment {
                        text: "x".to_owned()
                    }),
                    text("b")
                ],
            )]),
        );
    }

    #[test]
    fn should_parse_valueless_attributes_as_empty_values() {
        assert_eq!(
            parse("<input disabled>").children,
            stamped(vec![element(
                "input",
                vec![attr("disabled", "")],
                Vec::new()
            )]),
        );
    }

    #[test]
    fn should_parse_an_empty_input_as_an_empty_document() {
        assert!(parse("").children.is_empty());
    }

    #[test]
    fn should_assign_document_order_ids_at_start_tag_time() {
        // D60 seam: every element carries a stable id, assigned by the tree
        // builder in start-tag (document) order — the identity token layout
        // (run identity) and hydration (the realm element map) agree on.
        let doc = parse("<div><span></span><p></p></div>");
        let div = doc.children[0].as_element().expect("div");
        assert_eq!(div.id, 0);
        let span = div.children[0].as_element().expect("span");
        assert_eq!(span.id, 1);
        let p = div.children[1].as_element().expect("p");
        assert_eq!(p.id, 2);
    }

    #[test]
    fn should_assign_ids_to_void_elements_in_start_order() {
        // Void elements are created (not pushed) — they carry ids too.
        let doc = parse("<p>a<br>b</p>");
        let p = doc.children[0].as_element().expect("p");
        assert_eq!(p.id, 0);
        let br = p.children[1].as_element().expect("br");
        assert_eq!(br.id, 1);
    }

    #[test]
    fn should_assign_ids_across_implicit_closes_in_start_order() {
        // Implicitly closed/reopened elements keep start-tag order ids.
        let doc = parse("<div><p>a<p>b</div>");
        let div = doc.children[0].as_element().expect("div");
        assert_eq!(div.id, 0);
        let first = div.children[0].as_element().expect("first p");
        assert_eq!(first.id, 1);
        let second = div.children[1].as_element().expect("second p");
        assert_eq!(second.id, 2);
    }

    #[test]
    fn should_parse_a_fixture_like_document() {
        let html = "<!DOCTYPE html><html lang=\"en\"><head><title>T</title></head>\
                    <body><h1>H</h1><p>P</p></body></html>";
        let doc = parse(html);
        assert_eq!(doc.children.len(), 2);
        let html_el = doc.children[1].as_element().expect("html element");
        assert_eq!(html_el.name, "html");
        assert_eq!(html_el.attribute("lang"), Some("en"));
        assert_eq!(html_el.children.len(), 2);
        let head = html_el.children[0].as_element().expect("head");
        let body = html_el.children[1].as_element().expect("body");
        // text_content concatenates direct text children only (tree.rs),
        // so the nested title/h1/p are navigated structurally.
        let title = head.children[0].as_element().expect("title");
        assert_eq!(title.name, "title");
        assert_eq!(title.text_content(), "T");
        assert_eq!(body.children.len(), 2);
        let h1 = body.children[0].as_element().expect("h1");
        let para = body.children[1].as_element().expect("p");
        assert_eq!((h1.name.as_str(), para.name.as_str()), ("h1", "p"));
        assert_eq!(h1.text_content(), "H");
        assert_eq!(para.text_content(), "P");
    }

    // --- Raw text / RCDATA through the tree builder (leg 64, D72) ---------------
    //
    // The tokenizer's raw-text bodies land as the element's text content —
    // the shape the consumers read: layout's textarea value (D43), the D33
    // stylesheet glue (style text_content), and (later) inline script
    // execution.

    #[test]
    fn should_keep_script_content_as_a_single_verbatim_text_child_when_parsed() {
        let doc = parse("<body><script>var a = \"<div>\" && b;</script></body>");
        let body = doc.children[0].as_element().expect("body");
        let script = body.children[0].as_element().expect("script element");
        assert_eq!(script.name, "script");
        assert_eq!(
            script.text_content(),
            "var a = \"<div>\" && b;",
            "the body is verbatim text — no markup, no decoded references"
        );
    }

    #[test]
    fn should_decode_textarea_content_as_rcdata_when_parsed() {
        let doc = parse("<body><textarea>a &amp; b <c</textarea></body>");
        let body = doc.children[0].as_element().expect("body");
        let textarea = body.children[0].as_element().expect("textarea element");
        assert_eq!(
            textarea.text_content(),
            "a & b <c",
            "references decode; the tag-looking run stays literal text"
        );
    }

    #[test]
    fn should_keep_style_content_verbatim_when_parsed() {
        let doc = parse(
            "<html><head><style>.a > .b { content: \"&lt;\" }</style></head>\
             <body><p>P</p></body></html>",
        );
        let html_el = doc.children[0].as_element().expect("html element");
        let head = html_el.children[0].as_element().expect("head");
        let style = head.children[0].as_element().expect("style element");
        assert_eq!(
            style.text_content(),
            ".a > .b { content: \"&lt;\" }",
            "the stylesheet text rides verbatim (the D33 glue consumes it as-is)"
        );
    }
}
