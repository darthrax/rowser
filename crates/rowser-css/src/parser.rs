//! Stylesheet parsing: turns CSS text into a [`Stylesheet`] of qualified
//! rules (leg 14, D33). Infallible with deterministic recovery, mirroring
//! [`rowser_dom::parse`]'s posture: stray `}` ignored, unterminated blocks
//! dropped at EOF, at-rules skipped, invalid declarations dropped.

use crate::selector::{Cursor, Selector, parse_selector_list};

/// A parsed stylesheet: the rule list in source order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stylesheet {
    /// Rules in source order.
    pub rules: Vec<Rule>,
}

/// One qualified rule: a selector list plus its declaration block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// The selectors this rule applies to (never empty in parsed rules).
    pub selectors: Vec<Selector>,
    /// The declarations of the rule's block, in source order.
    pub declarations: Vec<Declaration>,
}

/// One `name: value` declaration. The name is ASCII-lowercased (CSS
/// property names are case-insensitive); the value is kept as a raw
/// trimmed string (typed interpretation lands with `rowser-layout`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    /// The property name, ASCII-lowercased.
    pub name: String,
    /// The raw value, trimmed; a trailing `!important` keyword is stripped
    /// (leg 79, D87). Kept verbatim otherwise.
    pub value: String,
    /// Whether the declaration carried the `!important` flag (leg 79,
    /// D87). An important declaration wins over normal ones regardless of
    /// specificity (the CSS Cascade ordering).
    pub important: bool,
}

/// Parses CSS text into a [`Stylesheet`].
///
/// Infallible with deterministic recovery (the [`rowser_dom::parse`] posture):
/// comments are skipped everywhere, at-rules are skipped (block or `;`
/// terminated), stray `}` are ignored, unterminated selector/declaration
/// blocks drop at EOF, and invalid selectors or declarations are dropped.
///
/// # Examples
///
/// ```
/// let sheet = rowser_css::parse("p { color: red; margin: 0 }");
/// assert_eq!(sheet.rules.len(), 1);
/// assert_eq!(sheet.rules[0].declarations[0].name, "color");
/// assert_eq!(sheet.rules[0].declarations[1].value, "0");
/// ```
#[must_use]
pub fn parse(css: &str) -> Stylesheet {
    let chars: Vec<char> = css.chars().collect();
    let mut cursor = Cursor::new(&chars);
    let mut rules = Vec::new();
    loop {
        cursor.skip_whitespace_and_comments();
        if cursor.eof() {
            break;
        }
        match cursor.peek() {
            Some('}') => {
                // Stray closing brace: ignore and continue.
                cursor.bump();
            }
            Some('@') => skip_at_rule(&mut cursor),
            _ => {
                match parse_qualified_rule(&mut cursor) {
                    Some(rule) => rules.push(rule),
                    // Dropped rule: either the selector or the block was
                    // invalid. If the cursor reached EOF nothing remains;
                    // otherwise keep parsing (the block was consumed).
                    None => {
                        if cursor.eof() {
                            break;
                        }
                    }
                }
            }
        }
    }
    Stylesheet { rules }
}

/// Parses one qualified rule: selector list, `{`, declaration block, `}`.
/// Returns `None` (having consumed to EOF) when the selector or the block
/// is unterminated.
fn parse_qualified_rule(cursor: &mut Cursor) -> Option<Rule> {
    // Selector text runs to the `{` (comments inside are handled by the
    // selector parser).
    let selector_start = cursor.position();
    while !cursor.eof() && cursor.peek() != Some('{') {
        cursor.bump();
    }
    if cursor.eof() {
        return None;
    }
    let selector_text: String = cursor.chars_range(selector_start).iter().collect();
    let selectors = parse_selector_list(&selector_text);
    if selectors.is_empty() {
        // Invalid selector list: still consume the block (the cursor is at
        // its `{`), drop the rule.
        skip_block(cursor);
        return None;
    }
    cursor.bump(); // '{'
    parse_declarations(cursor).map(|declarations| Rule {
        selectors,
        declarations,
    })
}

/// Parses declarations up to the matching `}` (consumed). Returns `None`
/// when the block is unterminated (EOF before `}`).
fn parse_declarations(cursor: &mut Cursor) -> Option<Vec<Declaration>> {
    let mut declarations = Vec::new();
    loop {
        cursor.skip_whitespace_and_comments();
        match cursor.peek() {
            None => return None,
            Some('}') => {
                cursor.bump();
                return Some(declarations);
            }
            Some(';') => {
                // Empty statement (`;;`): skip.
                cursor.bump();
                continue;
            }
            _ => {}
        }
        let segment = read_declaration_segment(cursor);
        cursor.skip_whitespace_and_comments();
        match cursor.peek() {
            Some(';') => {
                cursor.bump();
            }
            Some('}') => {
                cursor.bump();
                if let Some(declaration) = parse_declaration(&segment) {
                    declarations.push(declaration);
                }
                return Some(declarations);
            }
            // EOF or garbage directly after the segment: the block is
            // unterminated.
            _ => return None,
        }
        if let Some(declaration) = parse_declaration(&segment) {
            declarations.push(declaration);
        }
    }
}

/// Reads one declaration segment: everything up to the next `;` or `}` at
/// paren depth 0 and outside strings (quotes with `\` escapes). The
/// terminator is not consumed.
fn read_declaration_segment(cursor: &mut Cursor) -> String {
    let start = cursor.position();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    while let Some(ch) = cursor.bump() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' {
                    cursor.bump(); // escaped character
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ';' | '}' if depth == 0 => {
                    cursor.rollback();
                    break;
                }
                _ => {}
            },
        }
    }
    cursor.chars_range(start).iter().collect()
}

/// Splits a declaration segment into name and value at the first `:`
/// outside strings and parentheses. The name must be a non-empty run of
/// identifier characters (v0: ASCII-lowercased); the value is trimmed and
/// kept raw. Invalid or empty declarations yield `None`.
fn parse_declaration(segment: &str) -> Option<Declaration> {
    let chars: Vec<char> = segment.chars().collect();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut colon = None;
    for (index, ch) in chars.iter().enumerate() {
        match quote {
            Some(q) => {
                if *ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(*ch),
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ':' if depth == 0 => {
                    colon = Some(index);
                    break;
                }
                _ => {}
            },
        }
    }
    let colon = colon?;
    let name: String = chars[..colon].iter().collect();
    let value: String = chars[colon + 1..].iter().collect();
    let name = name.trim();
    let value = value.trim();
    if name.is_empty() || value.is_empty() {
        return None;
    }
    if !name
        .chars()
        .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
    {
        return None;
    }
    // Strip a trailing `!important` keyword (leg 79, D87). A value that is
    // empty once the keyword is stripped (`color: !important`) carries no
    // actual value, so the declaration is invalid.
    let (value, important) = strip_important_keyword(value);
    if value.is_empty() {
        return None;
    }
    Some(Declaration {
        name: name.to_ascii_lowercase(),
        value,
        important,
    })
}

/// Parses an inline `style` attribute value into declarations (leg 80,
/// D88): a `;`-separated declaration list without a selector or braces.
/// The recovery posture matches [`parse`]: comments are skipped, stray
/// `}` are ignored, empty statements (`;;`) skip, invalid declarations
/// drop, and a trailing `!important` is stripped with its flag (D87).
///
/// # Examples
///
/// ```
/// let declarations = rowser_css::parse_declaration_list("color: red; margin: 0 !important");
/// assert_eq!(declarations.len(), 2);
/// assert_eq!(declarations[0].name, "color");
/// assert!(declarations[1].important);
/// ```
#[must_use]
pub fn parse_declaration_list(value: &str) -> Vec<Declaration> {
    let chars: Vec<char> = value.chars().collect();
    let mut cursor = Cursor::new(&chars);
    let mut declarations = Vec::new();
    loop {
        cursor.skip_whitespace_and_comments();
        match cursor.peek() {
            None => break,
            // Empty statement (`;;`) and stray `}`: skip and continue.
            Some(';') | Some('}') => {
                cursor.bump();
                continue;
            }
            _ => {}
        }
        // The segment reader stops at the next `;`/`}` at depth 0 outside
        // strings, or at EOF; the terminator (if any) is consumed below.
        let segment = read_declaration_segment(&mut cursor);
        if let Some(declaration) = parse_declaration(&segment) {
            declarations.push(declaration);
        }
        cursor.skip_whitespace_and_comments();
        match cursor.peek() {
            Some(';') | Some('}') => {
                cursor.bump();
            }
            _ => {}
        }
        if cursor.eof() {
            break;
        }
    }
    declarations
}

/// Strips a trailing `!important` keyword (case-insensitive) from a trimmed
/// declaration value (leg 79, D87). Returns the remaining value
/// (right-trimmed) and whether the keyword was present. The keyword is
/// recognized only at the value's end — a quoted `!important` is value
/// text (its closing quote is the last character), so it never matches.
fn strip_important_keyword(value: &str) -> (String, bool) {
    const KEYWORD: &str = "!important";
    if value.len() < KEYWORD.len() {
        return (value.to_owned(), false);
    }
    let cut = value.len() - KEYWORD.len();
    // The keyword is ASCII, so a value ending in it cuts at a char
    // boundary; a non-boundary cut means the tail is not the keyword.
    if !value.is_char_boundary(cut) {
        return (value.to_owned(), false);
    }
    let (head, tail) = value.split_at(cut);
    if tail.eq_ignore_ascii_case(KEYWORD) {
        (head.trim_end().to_owned(), true)
    } else {
        (value.to_owned(), false)
    }
}

/// Skips an at-rule: `@keyword`, its prelude, then either a balanced
/// `{...}` block or a `;`-terminated statement. Unterminated constructs run
/// to EOF. Quoted prelude sections (e.g. `@charset "..."`) are skipped
/// whole.
fn skip_at_rule(cursor: &mut Cursor) {
    cursor.bump(); // '@'
    let _ = cursor.parse_identifier();
    // Skip the prelude up to the block start, the statement end, or EOF.
    loop {
        cursor.skip_whitespace_and_comments();
        match cursor.peek() {
            None => return,
            Some('{') => {
                skip_block(cursor);
                return;
            }
            Some(';') => {
                cursor.bump();
                return;
            }
            Some('\'' | '"') => skip_quoted(cursor),
            _ => {
                cursor.bump();
            }
        }
    }
}

/// Skips a quoted string (`'...'` or `"..."`, `\` escapes handled); the
/// opening quote is consumed here. Unterminated strings run to EOF.
fn skip_quoted(cursor: &mut Cursor) {
    let quote = match cursor.bump() {
        Some(q) => q,
        None => return,
    };
    while let Some(ch) = cursor.bump() {
        if ch == '\\' {
            cursor.bump(); // escaped character
        } else if ch == quote {
            break;
        }
    }
}

/// Skips a balanced `{...}` block (the opening `{` consumed here; nesting
/// counted; strings and comments do not hide braces).
fn skip_block(cursor: &mut Cursor) {
    if cursor.peek() != Some('{') {
        return;
    }
    cursor.bump();
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    while let Some(ch) = cursor.bump() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' {
                    cursor.bump();
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '/' if cursor.peek() == Some('*') => {
                    cursor.bump();
                    while let Some(inner) = cursor.bump() {
                        if inner == '*' && cursor.peek() == Some('/') {
                            cursor.bump();
                            break;
                        }
                    }
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selector::{Combinator, SimpleSelector};

    fn decl(name: &str, value: &str) -> Declaration {
        Declaration {
            name: name.to_owned(),
            value: value.to_owned(),
            important: false,
        }
    }

    /// A declaration carrying the `!important` flag (leg 79, D87).
    fn decl_imp(name: &str, value: &str) -> Declaration {
        Declaration {
            name: name.to_owned(),
            value: value.to_owned(),
            important: true,
        }
    }

    #[test]
    fn should_parse_a_simple_rule() {
        let sheet = parse("p { color: red; }");
        assert_eq!(sheet.rules.len(), 1);
        let rule = &sheet.rules[0];
        assert_eq!(rule.selectors.len(), 1);
        assert_eq!(rule.declarations, vec![decl("color", "red")]);
    }

    #[test]
    fn should_parse_multiple_rules() {
        let sheet = parse("h1 { margin: 0 } .box { padding: 4px }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[1].declarations, vec![decl("padding", "4px")]);
    }

    #[test]
    fn should_skip_comments_everywhere() {
        let sheet = parse("/* lead */ p /* mid */ { /* in */ color: red; /* tail */ }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations, vec![decl("color", "red")]);
    }

    #[test]
    fn should_skip_at_rules_including_blocks() {
        let sheet =
            parse("@charset \"utf-8\";\n@media screen { p { color: red } }\nhtml { margin: 0 }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors.len(), 1);
        assert_eq!(sheet.rules[0].declarations, vec![decl("margin", "0")]);
    }

    #[test]
    fn should_ignore_stray_closing_braces() {
        let sheet = parse("} p { color: red } }");
        assert_eq!(sheet.rules.len(), 1);
    }

    #[test]
    fn should_drop_unterminated_rule_at_eof() {
        let sheet = parse("p { color: red");
        assert!(sheet.rules.is_empty());
    }

    #[test]
    fn should_drop_unterminated_selector_at_eof() {
        let sheet = parse("p { color: red } div");
        assert_eq!(sheet.rules.len(), 1);
    }

    #[test]
    fn should_skip_declarations_without_a_colon() {
        let sheet = parse("p { color; margin: 0 }");
        assert_eq!(sheet.rules[0].declarations, vec![decl("margin", "0")]);
    }

    #[test]
    fn should_skip_empty_and_colon_less_declarations() {
        let sheet = parse("p { ; color: red ;; : blue; }");
        assert_eq!(sheet.rules[0].declarations, vec![decl("color", "red")]);
    }

    #[test]
    fn should_lowercase_property_names_and_keep_value_case() {
        let sheet = parse("p { COLOR: ReD; Font-Weight: Bold }");
        assert_eq!(
            sheet.rules[0].declarations,
            vec![decl("color", "ReD"), decl("font-weight", "Bold")]
        );
    }

    #[test]
    fn should_trim_declarations_across_whitespace_and_newlines() {
        let sheet = parse("p {\n  color :  red ;\n  margin:0\n}");
        assert_eq!(
            sheet.rules[0].declarations,
            vec![decl("color", "red"), decl("margin", "0")]
        );
    }

    #[test]
    fn should_keep_values_with_parens_and_strings_intact() {
        let sheet = parse("p { content: \"a;b\"; background: url(x.png); }");
        assert_eq!(
            sheet.rules[0].declarations,
            vec![decl("content", "\"a;b\""), decl("background", "url(x.png)"),]
        );
    }

    #[test]
    fn should_parse_an_empty_stylesheet() {
        assert!(parse("").rules.is_empty());
        assert!(parse("   \n\t ").rules.is_empty());
        assert!(parse("/* only a comment */").rules.is_empty());
    }

    #[test]
    fn should_drop_rule_with_invalid_selector_but_keep_later_rules() {
        let sheet = parse("div:hover { color: red }\np { margin: 0 }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations, vec![decl("margin", "0")]);
    }

    #[test]
    fn should_parse_combinator_selectors_in_rules() {
        let sheet = parse(".row > div { flex: 1 }");
        assert_eq!(sheet.rules[0].selectors[0].parts.len(), 2);
        assert_eq!(
            sheet.rules[0].selectors[0].parts[1].combinator,
            Some(Combinator::Child)
        );
        assert_eq!(sheet.rules[0].declarations, vec![decl("flex", "1")]);
    }

    #[test]
    fn should_handle_empty_declaration_block() {
        let sheet = parse("p { } q { color: red }");
        assert_eq!(sheet.rules.len(), 2);
        assert!(sheet.rules[0].declarations.is_empty());
        assert_eq!(
            sheet.rules[0].selectors[0].parts[0].compound.simples,
            vec![SimpleSelector::Type("p".to_owned())]
        );
    }

    #[test]
    fn should_parse_declaration_without_trailing_semicolon() {
        let sheet = parse("p { color: red }");
        assert_eq!(sheet.rules[0].declarations, vec![decl("color", "red")]);
    }

    // --- The `!important` flag (leg 79, D87) ---------------------------------

    #[test]
    fn should_detect_an_important_declaration() {
        let sheet = parse("p { color: red !important }");
        assert_eq!(
            sheet.rules[0].declarations,
            vec![decl_imp("color", "red")],
            "the flag is detected and the value keeps its content, minus the keyword"
        );
    }

    #[test]
    fn should_detect_the_important_keyword_case_insensitively() {
        for css in [
            "p { color: red !IMPORTANT }",
            "p { color: red !Important }",
            "p { color: red !important }",
            "p { color: red !important}",
        ] {
            let sheet = parse(css);
            assert_eq!(
                sheet.rules[0].declarations,
                vec![decl_imp("color", "red")],
                "{css}"
            );
        }
    }

    #[test]
    fn should_treat_a_declaration_without_the_keyword_as_normal() {
        let sheet = parse("p { color: red }");
        assert_eq!(sheet.rules[0].declarations, vec![decl("color", "red")]);
        assert!(!sheet.rules[0].declarations[0].important);
    }

    #[test]
    fn should_drop_a_declaration_that_carries_only_the_keyword() {
        // `color: !important` has no value once the keyword is stripped —
        // the declaration is invalid; a sibling still parses.
        let sheet = parse("p { color: !important; margin: 0 }");
        assert_eq!(sheet.rules[0].declarations, vec![decl("margin", "0")]);
    }

    #[test]
    fn should_keep_an_important_keyword_inside_a_string_as_value_text() {
        // The keyword is only the keyword at the value's end, outside a
        // string; a quoted `!important` is value text.
        let sheet = parse("p { content: \"foo !important\" }");
        assert_eq!(
            sheet.rules[0].declarations,
            vec![decl("content", "\"foo !important\"")]
        );
    }

    #[test]
    fn should_select_type_selector_on_parsed_rule() {
        let sheet = parse("div p { color: red }");
        let selector = &sheet.rules[0].selectors[0];
        assert_eq!(selector.parts.len(), 2);
        assert_eq!(
            selector.parts[0].compound.simples,
            vec![SimpleSelector::Type("div".to_owned())]
        );
        assert_eq!(
            selector.parts[1].compound.simples,
            vec![SimpleSelector::Type("p".to_owned())]
        );
        assert_eq!(selector.parts[1].combinator, Some(Combinator::Descendant));
    }

    #[test]
    fn should_keep_selector_list_on_rule() {
        let sheet = parse("h1, h2, .title { color: red }");
        assert_eq!(sheet.rules[0].selectors.len(), 3);
    }

    // --- The inline style declaration list (leg 80, D88) ---------------------

    #[test]
    fn should_parse_a_simple_declaration_list() {
        assert_eq!(
            parse_declaration_list("color: red; margin: 0"),
            vec![decl("color", "red"), decl("margin", "0")]
        );
    }

    #[test]
    fn should_parse_a_list_without_a_trailing_semicolon() {
        assert_eq!(
            parse_declaration_list("color: red"),
            vec![decl("color", "red")]
        );
    }

    #[test]
    fn should_parse_an_empty_or_whitespace_only_list() {
        assert!(parse_declaration_list("").is_empty());
        assert!(parse_declaration_list("   \n\t ").is_empty());
        assert!(parse_declaration_list("/* comment only */").is_empty());
    }

    #[test]
    fn should_lowercase_names_and_keep_value_case_in_a_list() {
        assert_eq!(
            parse_declaration_list("COLOR: ReD"),
            vec![decl("color", "ReD")]
        );
    }

    #[test]
    fn should_detect_important_in_a_list() {
        assert_eq!(
            parse_declaration_list("color: red !important; margin: 0"),
            vec![decl_imp("color", "red"), decl("margin", "0")]
        );
    }

    #[test]
    fn should_drop_invalid_declarations_in_a_list() {
        // No colon, empty name, empty statement — the D33 invalid-declaration
        // posture; a valid sibling still parses.
        assert_eq!(
            parse_declaration_list("color; : red; ; color: blue"),
            vec![decl("color", "blue")]
        );
    }

    #[test]
    fn should_skip_comments_in_a_list() {
        assert_eq!(
            parse_declaration_list("/* lead */ color: red; /* tail */ margin: 0"),
            vec![decl("color", "red"), decl("margin", "0")]
        );
    }

    #[test]
    fn should_ignore_stray_braces_in_a_list() {
        // The top-level parse posture extends: a stray `}` is ignored.
        assert_eq!(
            parse_declaration_list("color: red } margin: 0"),
            vec![decl("color", "red"), decl("margin", "0")]
        );
    }

    #[test]
    fn should_keep_strings_and_parens_intact_in_a_list() {
        assert_eq!(
            parse_declaration_list("content: \"a;b\"; grid-template-columns: repeat(2, 50%)"),
            vec![
                decl("content", "\"a;b\""),
                decl("grid-template-columns", "repeat(2, 50%)"),
            ]
        );
    }
}
