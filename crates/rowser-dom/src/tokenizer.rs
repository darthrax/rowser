//! HTML tokenizer (Phase 2, leg 13; docs/decisions.md D32).
//!
//! A WHATWG-inspired tokenizer over a practical v0 subset: start/end tags,
//! attributes (quoted, single-quoted, unquoted, valueless), comments,
//! doctype, text runs, and character references (a minimal named set plus
//! numeric decimal/hex, semicolon-terminated only). Tag and attribute names
//! are ASCII-lowercased; everything else keeps source case.
//!
//! Error recovery is deterministic: malformed end tags are skipped to `>`,
//! unterminated tags/doctype/bang constructs are dropped at EOF, and
//! unterminated comments run to EOF. A `<` not followed by a letter, `!`, or
//! `/` is literal text.
//!
//! Raw text (leg 64, D72): `<script>`/`<style>` bodies are RAWTEXT — one
//! verbatim text run up to the matching end-tag-open (no character
//! references, no markup); `<textarea>`/`<title>` bodies are RCDATA — the
//! scan is the same, but character references decode in the body. The
//! end-tag-open condition is the spec's: `</` + the case-insensitive name +
//! an ASCII whitespace/solidus/'>' byte or EOF; an unterminated body runs
//! to EOF (the recovery posture above).
//!
//! v0 limits (recorded refinements): no legacy named references without a
//! semicolon, raw-text special-casing covers only the four tags above
//! (`noscript`/`iframe`/`xmp`/`noembed`/`plaintext` bodies and foreign
//! content still tokenize as markup), and a `>` inside an unquoted
//! attribute value terminates the value (character references are decoded
//! after the scan).

use crate::tree::Attribute;

/// One lexical token of an HTML input stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `<!DOCTYPE name ...>` (v0 keeps the first identifier only).
    Doctype {
        /// The doctype name, ASCII-lowercased.
        name: String,
    },
    /// `<!-- text -->` (the raw text between the markers).
    Comment {
        /// The comment text, verbatim.
        text: String,
    },
    /// A start tag with its attributes.
    StartTag {
        /// The tag name, ASCII-lowercased.
        name: String,
        /// Attributes in source order (duplicates kept; the tree builder
        /// applies first-wins).
        attributes: Vec<Attribute>,
        /// Whether the tag ended with `/>` (the HTML tree builder ignores
        /// this for non-void elements; recorded in D32).
        self_closing: bool,
    },
    /// An end tag (`</name>`); attributes inside an end tag are ignored.
    EndTag {
        /// The tag name, ASCII-lowercased.
        name: String,
    },
    /// A run of character data. Character references decode in ordinary
    /// text and in RCDATA bodies (`<textarea>`/`<title>`); RAWTEXT bodies
    /// (`<script>`/`<style>`) ride verbatim (leg 64, D72).
    Text {
        /// The decoded text, source whitespace kept verbatim.
        text: String,
    },
}

/// Tokenizes `input` into [`Token`]s in source order.
///
/// Infallible by design: malformed constructs are recovered deterministically
/// (see the module docs). Empty input yields no tokens.
///
/// # Example
///
/// ```
/// # fn main() {
/// use rowser_dom::Token;
/// let tokens = rowser_dom::tokenize("<p>hi</p>");
/// assert!(matches!(tokens[0], Token::StartTag { .. }));
/// assert_eq!(tokens.len(), 3);
/// # }
/// ```
pub fn tokenize(input: &str) -> Vec<Token> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0usize;
    // Byte index where the pending text run began, if any.
    let mut text_start: Option<usize> = None;

    // Appends the pending text run [text_start..i) as one decoded token.
    macro_rules! flush_text {
        () => {
            if let Some(start) = text_start.take() {
                if i > start {
                    let decoded = decode_char_refs(&input[start..i]);
                    if !decoded.is_empty() {
                        tokens.push(Token::Text { text: decoded });
                    }
                }
            }
        };
    }

    while i < len {
        if bytes[i] != b'<' {
            if text_start.is_none() {
                text_start = Some(i);
            }
            i += 1;
            continue;
        }
        let rest = &input[i..];
        if rest.starts_with("<!--") {
            flush_text!();
            let body_start = i + 4;
            match input[body_start..].find("-->") {
                Some(offset) => {
                    tokens.push(Token::Comment {
                        text: input[body_start..body_start + offset].to_owned(),
                    });
                    i = body_start + offset + 3;
                }
                None => {
                    // Unterminated comment: run to EOF (deterministic recovery).
                    tokens.push(Token::Comment {
                        text: input[body_start..].to_owned(),
                    });
                    i = len;
                }
            }
        } else if rest.starts_with("<!") {
            flush_text!();
            i = match scan_bang_decl(input, i) {
                Some((token, next)) => {
                    tokens.push(token);
                    next
                }
                None => len, // unterminated: dropped
            };
        } else if rest.starts_with("</") {
            flush_text!();
            let (token, next) = scan_end_tag(input, i);
            if let Some(token) = token {
                tokens.push(token);
            }
            i = next;
        } else if i + 1 < len && bytes[i + 1].is_ascii_alphabetic() {
            flush_text!();
            i = match scan_start_tag(input, i) {
                Some((token, next)) => {
                    // Raw-text special-casing (leg 64, D72): a start tag
                    // for a raw-text tag is followed by one verbatim (or
                    // RCDATA-decoded) text run up to the matching
                    // end-tag-open, before the main scan resumes.
                    let raw_kind = match &token {
                        Token::StartTag { name, .. } => raw_text_kind(name),
                        _ => None,
                    };
                    tokens.push(token);
                    match raw_kind {
                        Some((tag_name, decode_refs)) => {
                            let (raw, end) = scan_raw_text(input, next, tag_name);
                            let text = if decode_refs {
                                decode_char_refs(&raw)
                            } else {
                                raw
                            };
                            if !text.is_empty() {
                                tokens.push(Token::Text { text });
                            }
                            end
                        }
                        None => next,
                    }
                }
                None => len, // unterminated tag: dropped
            };
        } else {
            // A '<' not opening a construct is literal text.
            if text_start.is_none() {
                text_start = Some(i);
            }
            i += 1;
        }
    }
    flush_text!();
    tokens
}

/// Bytes that terminate a tag name (HTML: whitespace, solidus, greater-than).
const fn is_tag_name_end(byte: u8) -> bool {
    byte == b'/' || byte == b'>' || byte.is_ascii_whitespace()
}

/// The raw-text tags the v0 tokenizer special-cases, as
/// `(tag name, whether character references decode)`. `script`/`style` are
/// RAWTEXT (verbatim); `textarea`/`title` are RCDATA (references decode,
/// markup stays literal). The v0 subset is the four tags the D32/D33
/// refinement lists name; `noscript`/`iframe`/`xmp`/`noembed`/`plaintext`
/// bodies and foreign content stay recorded refinements. The name is
/// returned as `&'static str` so the caller can push the token before the
/// scan (no borrow of the token survives).
fn raw_text_kind(name: &str) -> Option<(&'static str, bool)> {
    match name {
        "script" => Some(("script", false)),
        "style" => Some(("style", false)),
        "textarea" => Some(("textarea", true)),
        "title" => Some(("title", true)),
        _ => None,
    }
}

/// Scans a raw-text body from `from` up to the appropriate end-tag-open for
/// `name` (the spec condition: `</` + the case-insensitive name + an ASCII
/// whitespace/solidus/'>' byte or EOF). Returns the verbatim body slice and
/// the index of the end tag's opening `<` — or `len` at EOF (an
/// unterminated body runs to EOF, the module docs' deterministic recovery).
/// The body never tokenizes: a non-matching `</...>` stays content, and
/// character references are the caller's step (the RCDATA decode).
///
/// Byte-level slicing is boundary-safe: `<`, `/`, and the name terminators
/// are ASCII (never UTF-8 continuation bytes), and the loop only exits at a
/// `<` boundary or the string end.
fn scan_raw_text(input: &str, from: usize, name: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = from;
    while i + 1 < len {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' {
            let mut k = i + 2;
            while k < len && !is_tag_name_end(bytes[k]) {
                k += 1;
            }
            if k > i + 2
                && input[i + 2..k].eq_ignore_ascii_case(name)
                && (k >= len || is_tag_name_end(bytes[k]))
            {
                return (input[from..i].to_owned(), i);
            }
        }
        i += 1;
    }
    (input[from..].to_owned(), len)
}

/// Scans a `<!...>` construct at `at`: a doctype (keyword + first identifier)
/// or, for any other bang construct, a comment with the raw inner text.
/// Returns `None` (drop the construct) when no `>` is found before EOF.
fn scan_bang_decl(input: &str, at: usize) -> Option<(Token, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    // First identifier after '<!'.
    let mut k = at + 2;
    while k < len && bytes[k] != b'>' && !bytes[k].is_ascii_whitespace() {
        k += 1;
    }
    let word = &input[at + 2..k];
    if !word.eq_ignore_ascii_case("doctype") {
        // Bogus comment: raw text up to '>'.
        let close = input[k..].find('>')? + k;
        return Some((
            Token::Comment {
                text: input[at + 2..close].to_owned(),
            },
            close + 1,
        ));
    }
    // Doctype: skip whitespace, take the name identifier.
    while k < len && bytes[k].is_ascii_whitespace() {
        k += 1;
    }
    let name_start = k;
    while k < len && bytes[k] != b'>' && !bytes[k].is_ascii_whitespace() {
        k += 1;
    }
    let name = input[name_start..k].to_ascii_lowercase();
    // Skip to the closing '>'.
    let close = input[k..].find('>')? + k;
    Some((Token::Doctype { name }, close + 1))
}

/// Scans an end tag at `at` (the `<`). Returns the token (if any) and the
/// next input index. Attributes inside an end tag are ignored. A non-letter
/// after `</` is a malformed end tag: skipped to `>` with no token; an
/// unterminated construct skips to EOF.
fn scan_end_tag(input: &str, at: usize) -> (Option<Token>, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    if at + 2 >= len || !bytes[at + 2].is_ascii_alphabetic() {
        // Malformed: skip to the next '>' (deterministic recovery).
        return match input[at..].find('>') {
            Some(offset) => (None, at + offset + 1),
            None => (None, len),
        };
    }
    let mut k = at + 2;
    while k < len && !is_tag_name_end(bytes[k]) {
        k += 1;
    }
    let name = input[at + 2..k].to_ascii_lowercase();
    match input[k..].find('>') {
        Some(offset) => (Some(Token::EndTag { name }), k + offset + 1),
        None => (None, len),
    }
}

/// Scans a start tag at `at` (the `<`), including its attribute list and the
/// self-closing flag. Returns `None` when the tag is unterminated at EOF
/// (dropped, per the module docs).
fn scan_start_tag(input: &str, at: usize) -> Option<(Token, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut k = at + 1;
    while k < len && !is_tag_name_end(bytes[k]) {
        k += 1;
    }
    let name = input[at + 1..k].to_ascii_lowercase();
    let mut attributes: Vec<Attribute> = Vec::new();
    let mut self_closing = false;
    let mut terminated = false;

    while k < len {
        skip_ascii_whitespace(bytes, &mut k);
        if k >= len {
            break; // unterminated: drop the tag
        }
        match bytes[k] {
            b'>' => {
                k += 1;
                terminated = true;
                break;
            }
            b'/' => {
                if k + 1 < len && bytes[k + 1] == b'>' {
                    self_closing = true;
                    k += 2;
                    terminated = true;
                    break;
                }
                k += 1; // stray solidus: skip
                continue;
            }
            _ => {}
        }
        // Attribute name.
        let name_start = k;
        while k < len
            && bytes[k] != b'='
            && !bytes[k].is_ascii_whitespace()
            && bytes[k] != b'/'
            && bytes[k] != b'>'
        {
            k += 1;
        }
        if k == name_start {
            // Defensive: cannot happen (the byte is none of the terminators).
            k += 1;
            continue;
        }
        let attr_name = input[name_start..k].to_ascii_lowercase();
        // Optional value: whitespace around '=' is allowed; a valueless
        // attribute gets the empty string.
        let save = k;
        skip_ascii_whitespace(bytes, &mut k);
        if k < len && bytes[k] == b'=' {
            k += 1;
            skip_ascii_whitespace(bytes, &mut k);
            let raw = if k < len && (bytes[k] == b'"' || bytes[k] == b'\'') {
                let quote = bytes[k];
                k += 1;
                let value_start = k;
                while k < len && bytes[k] != quote {
                    k += 1;
                }
                let captured = &input[value_start..k];
                if k < len {
                    k += 1; // closing quote (EOF leaves the tag unterminated)
                }
                captured.to_owned()
            } else {
                let value_start = k;
                while k < len && !bytes[k].is_ascii_whitespace() && bytes[k] != b'>' {
                    k += 1;
                }
                input[value_start..k].to_owned()
            };
            attributes.push(Attribute {
                name: attr_name,
                value: decode_char_refs(&raw),
            });
        } else {
            k = save; // valueless attribute; the whitespace stays unconsumed
            attributes.push(Attribute {
                name: attr_name,
                value: String::new(),
            });
        }
    }

    terminated.then_some((
        Token::StartTag {
            name,
            attributes,
            self_closing,
        },
        k,
    ))
}

/// Advances `k` past ASCII whitespace (space, tab, LF, CR, FF).
fn skip_ascii_whitespace(bytes: &[u8], k: &mut usize) {
    while *k < bytes.len() && bytes[*k].is_ascii_whitespace() {
        *k += 1;
    }
}

/// Decodes character references in `input` (module docs: minimal named set
/// plus numeric decimal/hex, semicolon-terminated only). Everything else is
/// copied verbatim, so invalid references stay literal.
fn decode_char_refs(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            // Copy the run up to the next '&' (or EOF) verbatim; '&' is
            // ASCII, so slice boundaries are always char boundaries.
            let next = input[i + 1..]
                .find('&')
                .map_or(bytes.len(), |offset| i + 1 + offset);
            out.push_str(&input[i..next]);
            i = next;
            continue;
        }
        match parse_char_ref(input, i) {
            Some((ch, end)) => {
                out.push(ch);
                i = end;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// Parses the character reference starting at the `&` at `at`; returns the
/// decoded char and the index just past its terminating `;`. `None` when the
/// input is not a valid v0 reference (unknown name, missing `;`, bad or
/// overflowing digits, or a non-scalar numeric value).
fn parse_char_ref(input: &str, at: usize) -> Option<(char, usize)> {
    let rest = input.get(at + 1..)?;
    if let Some(digits_start_rel) = rest.strip_prefix('#') {
        // '#' plus an optional 'x'/'X' prefix; offsets below are in `rest`
        // coordinates (rest[0] == '#').
        let (radix, prefix_len) =
            if digits_start_rel.starts_with('x') || digits_start_rel.starts_with('X') {
                (16, 2)
            } else {
                (10, 1)
            };
        let digits_rel = &digits_start_rel[prefix_len - 1..];
        // Digits end at the first non-digit character (the ';' or junk).
        let digit_end = digits_rel
            .char_indices()
            .find(|(_, c)| !c.is_digit(radix))
            .map_or(digits_rel.len(), |(idx, _)| idx);
        let digits = &digits_rel[..digit_end];
        if digits.is_empty() {
            return None;
        }
        let digits_end_rel = prefix_len + digit_end;
        if !rest[digits_end_rel..].starts_with(';') {
            return None;
        }
        let value = u32::from_str_radix(digits, radix).ok()?;
        let ch = char::from_u32(value)?;
        return Some((ch, at + 1 + digits_end_rel + 1));
    }
    for (name, ch) in NAMED_REFS {
        if let Some(after) = rest.strip_prefix(name)
            && after.starts_with(';')
        {
            return Some((ch, at + 1 + name.len() + 1));
        }
    }
    None
}

/// Named character references decoded by the tokenizer (v0 minimal set).
const NAMED_REFS: [(&str, char); 6] = [
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn start(name: &str, attributes: Vec<Attribute>, self_closing: bool) -> Token {
        Token::StartTag {
            name: name.to_owned(),
            attributes,
            self_closing,
        }
    }

    fn attr(name: &str, value: &str) -> Attribute {
        Attribute {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    #[test]
    fn should_tokenize_a_simple_element_in_order() {
        assert_eq!(
            tokenize("<div>hi</div>"),
            vec![
                start("div", Vec::new(), false),
                Token::Text {
                    text: "hi".to_owned()
                },
                Token::EndTag {
                    name: "div".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_lowercase_tag_and_attribute_names() {
        assert_eq!(
            tokenize("<DIV CLASS=\"X\" Data-N=7>"),
            vec![start(
                "div",
                vec![attr("class", "X"), attr("data-n", "7")],
                false
            )]
        );
    }

    #[test]
    fn should_tokenize_quoted_unquoted_and_valueless_attributes() {
        // Double-, single-, and unquoted values plus a valueless attribute.
        assert_eq!(
            tokenize("<a href=/x title='y z' disabled data-n=1>"),
            vec![start(
                "a",
                vec![
                    attr("href", "/x"),
                    attr("title", "y z"),
                    attr("disabled", ""),
                    attr("data-n", "1"),
                ],
                false
            )]
        );
    }

    #[test]
    fn should_allow_whitespace_around_the_attribute_equals() {
        assert_eq!(
            tokenize("<input type = \"text\" >"),
            vec![start("input", vec![attr("type", "text")], false)]
        );
    }

    #[test]
    fn should_parse_the_self_closing_flag() {
        assert!(matches!(
            tokenize("<br/>")[0],
            Token::StartTag {
                self_closing: true,
                ..
            }
        ));
        assert!(matches!(
            tokenize("<br>")[0],
            Token::StartTag {
                self_closing: false,
                ..
            }
        ));
        // A stray slash not followed by '>' is not the flag (spec: the
        // self-closing start tag state falls back to attribute parsing).
        assert!(matches!(
            tokenize("<br / >")[0],
            Token::StartTag {
                self_closing: false,
                ..
            }
        ));
    }

    #[test]
    fn should_tokenize_comments_and_keep_adjacent_text() {
        assert_eq!(
            tokenize("a<!-- hello -->b"),
            vec![
                Token::Text {
                    text: "a".to_owned()
                },
                Token::Comment {
                    text: " hello ".to_owned()
                },
                Token::Text {
                    text: "b".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_run_an_unterminated_comment_to_eof() {
        assert_eq!(
            tokenize("<!-- abc"),
            vec![Token::Comment {
                text: " abc".to_owned()
            }]
        );
    }

    #[test]
    fn should_tokenize_doctype_and_bang_constructs() {
        assert_eq!(
            tokenize("<!DOCTYPE html>"),
            vec![Token::Doctype {
                name: "html".to_owned()
            }]
        );
        // Case-insensitive keyword; only the first identifier is kept.
        assert_eq!(
            tokenize("<!doctype HTML PUBLIC \"x\">"),
            vec![Token::Doctype {
                name: "html".to_owned()
            }]
        );
        // A non-doctype bang construct becomes a comment with its raw text.
        assert_eq!(
            tokenize("<!bogus>"),
            vec![Token::Comment {
                text: "bogus".to_owned()
            }]
        );
        // Unterminated bang constructs are dropped.
        assert_eq!(tokenize("<!DOCTYPE html"), Vec::<Token>::new());
    }

    #[test]
    fn should_keep_a_lone_lt_as_literal_text() {
        assert_eq!(
            tokenize("a < b"),
            vec![Token::Text {
                text: "a < b".to_owned()
            }]
        );
        assert_eq!(
            tokenize("<3 you"),
            vec![Token::Text {
                text: "<3 you".to_owned()
            }]
        );
    }

    #[test]
    fn should_decode_named_character_references_in_text() {
        assert_eq!(
            tokenize("<p>&amp;&lt;&gt;&quot;&apos;&nbsp;</p>")[1],
            Token::Text {
                text: "&<>\"'\u{a0}".to_owned()
            }
        );
    }

    #[test]
    fn should_decode_numeric_character_references_in_text() {
        assert_eq!(
            tokenize("<p>&#65;&#x41;&#X42;&#128512;</p>")[1],
            Token::Text {
                // 0x41 = 'A', 0x42 = 'B', 128512 = U+1F600.
                text: "AAB\u{1F600}".to_owned()
            }
        );
    }

    #[test]
    fn should_keep_invalid_character_references_literal() {
        // Unknown name, missing semicolon, bad digits, and overflow all stay
        // verbatim (the '&' is literal text).
        for input in ["&notit;", "&amp", "&#;", "&#xZZ;", "&#99999999999;", "&"] {
            assert_eq!(
                tokenize(input),
                vec![Token::Text {
                    text: input.to_owned()
                }],
                "input {input:?}"
            );
        }
    }

    #[test]
    fn should_decode_character_references_in_attribute_values() {
        // Quoted values decode named references; unquoted values decode too
        // (the scan still stops at whitespace/'>' first — see the next test).
        assert_eq!(
            tokenize("<a title=\"A &amp; B &lt;1\" href=/a&amp;b>"),
            vec![start(
                "a",
                vec![attr("title", "A & B <1"), attr("href", "/a&b")],
                false
            )]
        );
    }

    #[test]
    fn should_stop_an_unquoted_attribute_value_at_the_tag_closing_gt() {
        // The unquoted scan ends at the tag-closing '>'; what follows is text.
        // (An entity like '&gt;' contains no literal '>', so it passes the
        // scan and decodes inside the value — see the previous test.)
        assert_eq!(
            tokenize("<a href=/q>x>"),
            vec![
                start("a", vec![attr("href", "/q")], false),
                Token::Text {
                    text: "x>".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_keep_duplicate_attributes_in_token_order() {
        // First-wins dedup is the tree builder's job (D32).
        assert_eq!(
            tokenize("<div a=\"1\" a=\"2\">"),
            vec![start("div", vec![attr("a", "1"), attr("a", "2")], false)]
        );
    }

    #[test]
    fn should_skip_malformed_end_tags() {
        // Non-letter after '</' is skipped to '>' with no token.
        assert_eq!(tokenize("</ >"), Vec::<Token>::new());
        assert_eq!(tokenize("</>"), Vec::<Token>::new());
        assert_eq!(tokenize("</1x>"), Vec::<Token>::new());
        // Attributes inside a well-formed end tag are ignored.
        assert_eq!(
            tokenize("</div class=x>"),
            vec![Token::EndTag {
                name: "div".to_owned()
            }]
        );
    }

    #[test]
    fn should_drop_unterminated_tags_at_eof() {
        assert_eq!(tokenize("<div"), Vec::<Token>::new());
        assert_eq!(tokenize("<div class=\"x\""), Vec::<Token>::new());
        assert_eq!(
            tokenize("text<div"),
            vec![Token::Text {
                text: "text".to_owned()
            }]
        );
    }

    #[test]
    fn should_tokenize_empty_input_as_no_tokens() {
        assert_eq!(tokenize(""), Vec::<Token>::new());
    }

    #[test]
    fn should_preserve_utf8_text_verbatim() {
        assert_eq!(
            tokenize("<p>مرحبا — café</p>")[1],
            Token::Text {
                text: "مرحبا — café".to_owned()
            }
        );
    }

    #[test]
    fn should_interleave_tags_and_text_in_source_order() {
        let tokens = tokenize("<h1>T</h1><p>x<em>y</em></p>");
        assert_eq!(tokens.len(), 9);
        assert!(matches!(tokens[0], Token::StartTag { ref name, .. } if name == "h1"));
        assert_eq!(
            tokens[2],
            Token::EndTag {
                name: "h1".to_owned()
            }
        );
        assert!(matches!(tokens[3], Token::StartTag { ref name, .. } if name == "p"));
        assert!(matches!(tokens[5], Token::StartTag { ref name, .. } if name == "em"));
    }

    // --- Raw text / RCDATA special-casing (leg 64, D72) -------------------------
    //
    // `<script>`/`<style>` bodies are RAWTEXT (verbatim, no character
    // references, no markup); `<textarea>`/`<title>` bodies are RCDATA
    // (character references decode, markup stays literal). The v0 subset is
    // the four tags the D32/D33 refinement lists name.

    #[test]
    fn should_keep_a_script_body_verbatim_when_the_body_carries_markup_and_references() {
        // The body is one verbatim text run: `<div>` stays text, `a<b` stays
        // text, and `&amp;` does NOT decode (RAWTEXT — no references).
        let body = "var a = \"<div>\"; if (a<b && c>d) {} var s = \"&amp;\";";
        assert_eq!(
            tokenize(&format!("<script>{body}</script>")),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: body.to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_terminate_raw_text_on_a_case_insensitive_end_tag() {
        assert_eq!(
            tokenize("<script>a</SCRIPT>"),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: "a".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_terminate_raw_text_on_an_end_tag_with_trailing_whitespace_or_solidus() {
        // The spec's end-tag-open condition: the name followed by ASCII
        // whitespace, a solidus, or '>' (or EOF) ends the raw text.
        assert_eq!(
            tokenize("<script>a</script >b</script/>c"),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: "a".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
                Token::Text {
                    text: "b".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
                Token::Text {
                    text: "c".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_keep_a_nonmatching_end_tag_inside_raw_text_as_content() {
        // Only the matching name terminates the raw text; `</div>` is
        // content (the scanner keeps looking for `</script`).
        assert_eq!(
            tokenize("<script>a</div>b</script>"),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: "a</div>b".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_run_raw_text_to_eof_when_the_end_tag_is_missing() {
        // Deterministic recovery (the module docs): an unterminated raw text
        // runs to EOF.
        assert_eq!(
            tokenize("<script>var x = 1;"),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: "var x = 1;".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_enter_raw_text_for_a_self_closing_script_tag() {
        // The self-closing flag is ignored for HTML elements (D32): the
        // element opens and the body is script data regardless of `/>`.
        assert_eq!(
            tokenize("<script/>var x = 1;</script>"),
            vec![
                start("script", Vec::new(), true),
                Token::Text {
                    text: "var x = 1;".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_emit_no_text_token_for_an_empty_raw_text_body() {
        // An empty body yields no text token (the pending-run discipline:
        // empty runs never become tokens).
        assert_eq!(
            tokenize("<script></script>"),
            vec![
                start("script", Vec::new(), false),
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_keep_style_body_verbatim_including_combinators_and_references() {
        // RAWTEXT: the child combinator and the `&lt;` stay verbatim — CSS
        // has no HTML character references (the D33 stylesheet glue consumes
        // the text as-is).
        let css = ".a > .b { content: \"&lt;\" }";
        assert_eq!(
            tokenize(&format!("<style>{css}</style>")),
            vec![
                start("style", Vec::new(), false),
                Token::Text {
                    text: css.to_owned()
                },
                Token::EndTag {
                    name: "style".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_decode_character_references_in_textarea_and_keep_markup_literal() {
        // RCDATA: references decode, but `<b>` stays literal text — no tag
        // tokens inside the body (the D32 textarea fidelity the form layer
        // rides: layout reads the textarea's text_content as its value).
        assert_eq!(
            tokenize("<textarea>a &amp; b <b>c</b></textarea>"),
            vec![
                start("textarea", Vec::new(), false),
                Token::Text {
                    text: "a & b <b>c</b>".to_owned()
                },
                Token::EndTag {
                    name: "textarea".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_decode_character_references_in_title_text() {
        // RCDATA pin: the title body decodes like any RCDATA text.
        assert_eq!(
            tokenize("<title>A &amp; B</title>"),
            vec![
                start("title", Vec::new(), false),
                Token::Text {
                    text: "A & B".to_owned()
                },
                Token::EndTag {
                    name: "title".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_keep_adjacent_raw_text_elements_separate() {
        // Each raw-text body is its own token — adjacent elements never
        // merge into one run.
        assert_eq!(
            tokenize("<style>a{}</style><script>b()</script>"),
            vec![
                start("style", Vec::new(), false),
                Token::Text {
                    text: "a{}".to_owned()
                },
                Token::EndTag {
                    name: "style".to_owned()
                },
                start("script", Vec::new(), false),
                Token::Text {
                    text: "b()".to_owned()
                },
                Token::EndTag {
                    name: "script".to_owned()
                },
            ]
        );
    }

    #[test]
    fn should_terminate_raw_text_at_an_end_tag_open_without_a_closing_gt() {
        // `</script` at EOF still ends the raw text (the EOF lookahead);
        // the unterminated end tag itself is dropped (the module docs).
        assert_eq!(
            tokenize("<script>a</script"),
            vec![
                start("script", Vec::new(), false),
                Token::Text {
                    text: "a".to_owned()
                },
            ]
        );
    }
}
