//! Selector model and parsing: a v0 subset of CSS Selectors (leg 14, D33).
//!
//! Selectors are compound sequences joined by combinators. v0 supports type
//! (`div`), class (`.box`), id (`#main`), and universal (`*`) simple
//! selectors, descendant (whitespace) and child (`>`) combinators, and
//! comma-separated selector lists. Unsupported syntax (attribute selectors,
//! pseudo-classes) makes the selector invalid; callers drop it rather than
//! failing (infallible posture, D32 precedent). Type selectors are
//! ASCII-lowercased (HTML semantics); class/id names keep source case.

/// A parsed selector: compound selectors left to right, joined by
/// combinators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    /// The compound selectors of this selector, left to right. Never empty.
    /// `parts[0].combinator` is always `None`; every later part carries the
    /// combinator connecting it to the part before it.
    pub parts: Vec<SelectorPart>,
}

/// One compound selector plus the combinator connecting it to the previous
/// compound selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorPart {
    /// How this part connects to the previous one; `None` for the first
    /// part of a selector.
    pub combinator: Option<Combinator>,
    /// The compound selector itself (never contains zero simple selectors).
    pub compound: CompoundSelector,
}

/// A compound selector: simple selectors that all match the same element.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CompoundSelector {
    /// The simple selectors of this compound; never empty in parsed
    /// selectors.
    pub simples: Vec<SimpleSelector>,
}

/// One simple selector of a compound selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimpleSelector {
    /// `*` — matches any element.
    Universal,
    /// `div` — an element type name, ASCII-lowercased.
    Type(String),
    /// `.box` — a class token; source case kept (HTML class semantics).
    Class(String),
    /// `#main` — an id; source case kept.
    Id(String),
}

/// A combinator connecting two compound selectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    /// Whitespace — the left side matches at any ancestor depth.
    Descendant,
    /// `>` — the left side must match the immediate parent.
    Child,
}

impl Selector {
    /// Computes the CSS specificity of this selector as `(a, b, c)`:
    /// `a` = id count, `b` = class count, `c` = type count. Universal
    /// selectors and combinators contribute nothing.
    #[must_use]
    pub fn specificity(&self) -> (u32, u32, u32) {
        let mut a = 0;
        let mut b = 0;
        let mut c = 0;
        for part in &self.parts {
            for simple in &part.compound.simples {
                match simple {
                    SimpleSelector::Id(_) => a += 1,
                    SimpleSelector::Class(_) => b += 1,
                    SimpleSelector::Type(_) => c += 1,
                    SimpleSelector::Universal => {}
                }
            }
        }
        (a, b, c)
    }
}

/// Parses a comma-separated selector list. Invalid selectors are dropped
/// deterministically (skipped to the next comma); an all-invalid or empty
/// list yields an empty `Vec`.
#[must_use]
pub fn parse_selector_list(text: &str) -> Vec<Selector> {
    let chars: Vec<char> = text.chars().collect();
    let mut cursor = Cursor::new(&chars);
    let mut selectors = Vec::new();
    loop {
        cursor.skip_whitespace_and_comments();
        if cursor.eof() {
            break;
        }
        match cursor.parse_selector() {
            Some(selector) => selectors.push(selector),
            // Invalid selector: the cursor already stopped at the offending
            // position; skip to the next comma (or the block start, or the
            // end) and keep going.
            None => {
                while !cursor.eof() && cursor.peek() != Some(',') && cursor.peek() != Some('{') {
                    cursor.bump();
                }
            }
        }
        cursor.skip_whitespace_and_comments();
        if cursor.peek() == Some(',') {
            cursor.bump();
            continue;
        }
        if cursor.eof() {
            break;
        }
        // Garbage after a complete selector (no comma): drop the remainder.
        break;
    }
    selectors
}

/// A character cursor with CSS whitespace/comment skipping and identifier
/// scanning, shared by the selector and stylesheet parsers.
pub(crate) struct Cursor {
    chars: Vec<char>,
    pos: usize,
}

impl Cursor {
    /// Creates a cursor over `chars`.
    pub(crate) fn new(chars: &[char]) -> Self {
        Self {
            chars: chars.to_vec(),
            pos: 0,
        }
    }

    /// Returns the character at the cursor without consuming it.
    pub(crate) fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    /// Returns `true` at the end of the input.
    pub(crate) fn eof(&self) -> bool {
        self.pos >= self.chars.len()
    }

    /// Returns the current cursor position (for later range extraction).
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Returns the characters from `start` up to (not including) the
    /// current position.
    pub(crate) fn chars_range(&self, start: usize) -> &[char] {
        &self.chars[start..self.pos]
    }

    /// Steps the cursor back by one character (no-op at the start).
    pub(crate) fn rollback(&mut self) {
        self.pos = self.pos.saturating_sub(1);
    }

    /// Consumes and returns the current character, if any.
    pub(crate) fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    /// Skips whitespace and `/* ... */` comments. An unterminated comment
    /// runs to the end of the input (the DOM tokenizer's posture).
    pub(crate) fn skip_whitespace_and_comments(&mut self) {
        loop {
            while matches!(
                self.peek(),
                Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('\u{c}')
            ) {
                self.pos += 1;
            }
            if self.peek() == Some('/') && self.chars.get(self.pos + 1) == Some(&'*') {
                self.pos += 2;
                while !self.eof() {
                    if self.peek() == Some('*') && self.chars.get(self.pos + 1) == Some(&'/') {
                        self.pos += 2;
                        break;
                    }
                    self.pos += 1;
                }
                continue;
            }
            break;
        }
    }

    /// Parses a CSS identifier. Returns `None` when no identifier character
    /// is available (the cursor is not moved in that case).
    pub(crate) fn parse_identifier(&mut self) -> Option<String> {
        let mut name = String::new();
        let first = self.peek()?;
        if !can_start_identifier(first) {
            return None;
        }
        name.push(first);
        self.pos += 1;
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' || ch == '-' {
                name.push(ch);
                self.pos += 1;
            } else {
                break;
            }
        }
        Some(name)
    }

    /// Parses one selector: a compound, then any number of
    /// `combinator compound` pairs. Returns `None` for invalid selectors
    /// (unsupported syntax, empty compounds, dangling combinators); on
    /// `None` the cursor sits at the point of failure so the caller can
    /// recover to the next comma.
    fn parse_selector(&mut self) -> Option<Selector> {
        let mut parts: Vec<SelectorPart> = Vec::new();
        // Combinator detected after the previous compound, applied to the
        // part parsed next.
        let mut pending: Option<Combinator> = None;
        loop {
            self.skip_whitespace_and_comments();
            if self.eof() || self.peek() == Some(',') {
                break;
            }
            let compound = self.parse_compound()?;
            parts.push(SelectorPart {
                combinator: pending.take(),
                compound,
            });
            // Look ahead past whitespace for the next combinator.
            self.skip_whitespace_and_comments();
            match self.peek() {
                None | Some(',') => break,
                Some('>') => {
                    self.bump();
                    pending = Some(Combinator::Child);
                }
                Some(ch) if can_start_compound(ch) => {
                    pending = Some(Combinator::Descendant);
                }
                // Unsupported syntax (`:`, `[`, `+`, `~`, ...) or a dangling
                // combinator: the whole selector is invalid.
                _ => return None,
            }
        }
        if parts.is_empty() || pending.is_some() {
            // Empty selector (e.g. at a comma) or a dangling trailing
            // combinator (`div >`): invalid.
            return None;
        }
        Some(Selector { parts })
    }

    /// Parses one compound selector: one or more simple selectors. Returns
    /// `None` when the compound would be empty or hits unsupported syntax
    /// where a simple selector is expected.
    fn parse_compound(&mut self) -> Option<CompoundSelector> {
        let mut simples = Vec::new();
        loop {
            match self.peek() {
                Some('*') => {
                    self.bump();
                    simples.push(SimpleSelector::Universal);
                }
                Some('.') => {
                    self.bump();
                    let name = self.parse_identifier()?;
                    simples.push(SimpleSelector::Class(name));
                }
                Some('#') => {
                    self.bump();
                    let name = self.parse_identifier()?;
                    simples.push(SimpleSelector::Id(name));
                }
                Some(ch) if can_start_identifier(ch) => {
                    let name = self.parse_identifier().expect("identifier start");
                    simples.push(SimpleSelector::Type(name.to_ascii_lowercase()));
                }
                _ => break,
            }
        }
        if simples.is_empty() {
            None
        } else {
            Some(CompoundSelector { simples })
        }
    }
}

/// `true` when `ch` can start a compound selector (type, class, id, or
/// universal). Deliberately excludes `:`, `[`, `+`, `~` and friends so
/// unsupported syntax invalidates the selector instead of being skipped.
fn can_start_compound(ch: char) -> bool {
    ch == '*' || ch == '.' || ch == '#' || can_start_identifier(ch)
}

/// `true` when `ch` can start a CSS identifier (v0: Unicode-alphabetic, `_`,
/// or `-`; digits cannot start one).
fn can_start_identifier(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_' || ch == '-'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_sel(name: &str) -> SimpleSelector {
        SimpleSelector::Type(name.to_owned())
    }

    fn compound(simples: Vec<SimpleSelector>) -> CompoundSelector {
        CompoundSelector { simples }
    }

    #[test]
    fn should_parse_a_type_selector() {
        let selectors = parse_selector_list("p");
        assert_eq!(selectors.len(), 1);
        assert_eq!(
            selectors[0].parts,
            vec![SelectorPart {
                combinator: None,
                compound: compound(vec![type_sel("p")]),
            }]
        );
    }

    #[test]
    fn should_parse_class_id_and_universal_simple_selectors() {
        let box_sel = parse_selector_list(".box");
        assert_eq!(
            box_sel[0].parts[0].compound.simples,
            vec![SimpleSelector::Class("box".to_owned())]
        );
        let id_sel = parse_selector_list("#main");
        assert_eq!(
            id_sel[0].parts[0].compound.simples,
            vec![SimpleSelector::Id("main".to_owned())]
        );
        let all_sel = parse_selector_list("*");
        assert_eq!(
            all_sel[0].parts[0].compound.simples,
            vec![SimpleSelector::Universal]
        );
    }

    #[test]
    fn should_parse_compounds_with_multiple_simple_selectors() {
        let selectors = parse_selector_list("div.box#main");
        assert_eq!(selectors.len(), 1);
        assert_eq!(
            selectors[0].parts[0].compound.simples,
            vec![
                type_sel("div"),
                SimpleSelector::Class("box".to_owned()),
                SimpleSelector::Id("main".to_owned()),
            ]
        );
    }

    #[test]
    fn should_parse_descendant_combinator() {
        let selectors = parse_selector_list("ul li");
        assert_eq!(selectors[0].parts.len(), 2);
        assert_eq!(selectors[0].parts[0].combinator, None);
        assert_eq!(
            selectors[0].parts[1].combinator,
            Some(Combinator::Descendant)
        );
        assert_eq!(selectors[0].parts[1].compound.simples, vec![type_sel("li")]);
    }

    #[test]
    fn should_parse_child_combinator_with_and_without_whitespace() {
        for text in [".row > div", ".row>div", ".row   >   div"] {
            let selectors = parse_selector_list(text);
            assert_eq!(selectors.len(), 1, "input {text:?}");
            assert_eq!(selectors[0].parts.len(), 2);
            assert_eq!(
                selectors[0].parts[1].combinator,
                Some(Combinator::Child),
                "input {text:?}"
            );
        }
    }

    #[test]
    fn should_parse_selector_lists() {
        let selectors = parse_selector_list("h1, .title, div p");
        assert_eq!(selectors.len(), 3);
        assert_eq!(selectors[0].parts[0].compound.simples, vec![type_sel("h1")]);
        assert_eq!(selectors[2].parts.len(), 2);
    }

    #[test]
    fn should_reject_selectors_with_unsupported_syntax() {
        for text in ["a:hover", "a[rel]", "a + b", "a::before", "li:not(.x)"] {
            assert!(
                parse_selector_list(text).is_empty(),
                "input {text:?} must drop"
            );
        }
    }

    #[test]
    fn should_reject_empty_and_malformed_compounds() {
        // Malformed inputs must not panic and must yield no usable
        // selectors where the compound/combinator structure is broken.
        for text in [".", "#", ">", "div >", "> div", "", "  ", ",", "div,,p"] {
            let _ = parse_selector_list(text);
        }
        assert!(parse_selector_list("").is_empty());
        assert!(parse_selector_list(">").is_empty());
        assert!(parse_selector_list("div >").is_empty());
        assert!(parse_selector_list("> div").is_empty());
    }

    #[test]
    fn should_keep_valid_selectors_when_others_are_invalid() {
        let selectors = parse_selector_list("div:hover, p");
        assert_eq!(selectors.len(), 1);
        assert_eq!(selectors[0].parts[0].compound.simples, vec![type_sel("p")]);
    }

    #[test]
    fn should_compute_specificity() {
        assert_eq!(parse_selector_list("*")[0].specificity(), (0, 0, 0));
        assert_eq!(parse_selector_list("div")[0].specificity(), (0, 0, 1));
        assert_eq!(parse_selector_list(".box")[0].specificity(), (0, 1, 0));
        assert_eq!(parse_selector_list("#main")[0].specificity(), (1, 0, 0));
        assert_eq!(
            parse_selector_list("div.box#main p")[0].specificity(),
            (1, 1, 2)
        );
        assert_eq!(parse_selector_list("ul li a")[0].specificity(), (0, 0, 3));
    }

    #[test]
    fn should_skip_comments_in_selectors() {
        let selectors = parse_selector_list("div /* note */ > p");
        assert_eq!(selectors.len(), 1);
        assert_eq!(selectors[0].parts.len(), 2);
        assert_eq!(selectors[0].parts[1].combinator, Some(Combinator::Child));
    }

    #[test]
    fn should_lowercase_type_selectors_and_keep_class_case() {
        let selectors = parse_selector_list("DIV.Box");
        assert_eq!(
            selectors[0].parts[0].compound.simples,
            vec![type_sel("div"), SimpleSelector::Class("Box".to_owned())]
        );
    }
}
