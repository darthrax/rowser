//! The control-plane JSON layer v0 (leg 167 — the charter P1 agent
//! control surface, D49): the from-scratch minimal JSON parse/serialize
//! the MCP JSON-RPC framing rides (the D96/D97 from-scratch codec
//! discipline — the house writes its own wire codecs; no JSON crate
//! rides the workspace).
//!
//! The posture is fail-closed (the D56/D57 discipline): a malformed
//! document never parses into a partial value. The grammar is the
//! RFC 8259 core the control plane needs — objects, arrays, strings
//! (the six escapes + `\uXXXX` with surrogate pairs), numbers (the
//! JSON number shape), the three literals, and the JSON whitespace
//! set. Non-finite numbers serialize as `null` (the
//! `JSON.stringify` posture — the evaluate command's NaN/Infinity
//! shape); raw non-ASCII rides as UTF-8 (no `\u` escaping required).
//!
//! v0 recorded refinements: no duplicate-key merge policy (members
//! ride in order; lookup returns the first match); no streaming/
//! incremental parse (the listener frames complete messages first).

use std::fmt;

/// The maximum nesting depth the parser tolerates (the fail-closed gate —
/// control-plane messages never nest deeply; deep nesting fails closed
/// rather than risking the parser stack).
pub(crate) const MAX_NESTING_DEPTH: usize = 64;

/// Why a JSON document failed to parse (the fail-closed D56/D57 posture —
/// a malformed document never parses into a partial value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    /// The input ended mid-value (truncation inside the grammar).
    UnexpectedEnd,
    /// Characters rode after a complete value (or inside a number where
    /// the grammar had already completed one).
    TrailingCharacters,
    /// A character appeared where the grammar does not allow it (a
    /// missing comma/colon between members or elements).
    UnexpectedCharacter,
    /// A value position carried something that cannot start a value
    /// (an unknown literal, a stray sign, a trailing container comma).
    InvalidLiteral,
    /// A character mid-number broke the number grammar.
    InvalidNumber,
    /// An unknown escape character rode a string.
    InvalidEscape,
    /// A `\uXXXX` escape was malformed (non-hex digits, a short run, or
    /// a lone/mispaired surrogate).
    InvalidUnicodeEscape,
    /// A raw control character (< 0x20) rode a string.
    InvalidControlCharacter,
    /// A string had no closing quote.
    UnterminatedString,
    /// The nesting depth exceeded [`MAX_NESTING_DEPTH`].
    DepthExceeded,
    /// An object key position carried something other than a string.
    InvalidObjectKey,
    /// A string's collected bytes were not valid UTF-8 (defensive —
    /// unreachable for `&str` input, which the grammar guarantees).
    InvalidUtf8,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::UnexpectedEnd => "the input ended mid-value",
            Self::TrailingCharacters => "characters rode after the value",
            Self::UnexpectedCharacter => "a character appeared where the grammar does not allow it",
            Self::InvalidLiteral => "no value starts at this position",
            Self::InvalidNumber => "a character broke the number grammar",
            Self::InvalidEscape => "an unknown escape character rode the string",
            Self::InvalidUnicodeEscape => "the unicode escape was malformed",
            Self::InvalidControlCharacter => "a raw control character rode the string",
            Self::UnterminatedString => "the string had no closing quote",
            Self::DepthExceeded => "the nesting depth exceeded the cap",
            Self::InvalidObjectKey => "the object key was not a string",
            Self::InvalidUtf8 => "the string bytes were not valid UTF-8",
        };
        write!(f, "the JSON parse failed: {message}")
    }
}

impl std::error::Error for JsonError {}

/// A JSON value — the RFC 8259 core the control plane rides (the
/// D96/D97 from-scratch codec discipline).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    /// The `null` literal.
    Null,
    /// A `true`/`false` literal.
    Bool(bool),
    /// A number (the JSON number shape — non-finite values serialize as
    /// `null`, the `JSON.stringify` posture).
    Number(f64),
    /// A string (raw non-ASCII rides as UTF-8).
    String(String),
    /// An array.
    Array(Vec<Json>),
    /// An object — members ride in order (lookup returns the first
    /// match; the duplicate-key merge policy rides a recorded refinement).
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Parses a complete JSON document (fail-closed — the D56/D57
    /// posture). Trailing characters after the value fail closed.
    pub fn parse(input: &str) -> Result<Self, JsonError> {
        let mut parser = Parser {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 0,
        };
        parser.skip_whitespace();
        let value = parser.parse_value()?;
        parser.skip_whitespace();
        if parser.pos < parser.bytes.len() {
            return Err(JsonError::TrailingCharacters);
        }
        Ok(value)
    }

    /// The object member with the given key (the first match — the
    /// duplicate-key posture; `None` for non-objects and absent keys).
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The string value (the strict type gate — `None` for other shapes).
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    /// The array's elements (the strict type gate).
    // The read vocabulary of the JSON: v0's gates ride `as_str`/`as_u64`/
    // `get`; the array/bool/null readers ride the later control-surface
    // legs (input injection, DOM capture — the recorded refinement).
    #[allow(dead_code)] // the read vocabulary rides the later control-surface legs
    pub fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The value as a non-negative whole integer that fits `u64` (the
    /// strict gate — fractional, negative, non-finite, and overflowing
    /// values ride `None`; the control-plane index gates ride it).
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Number(value) if value.is_finite() && *value >= 0.0 && value.fract() == 0.0 => {
                let max = u64::MAX as f64;
                if *value < max {
                    Some(*value as u64)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The boolean value (the strict type gate).
    #[allow(dead_code)] // the read vocabulary rides the later control-surface legs
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Whether the value is `null`.
    #[allow(dead_code)] // the read vocabulary rides the later control-surface legs
    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(true) => f.write_str("true"),
            Json::Bool(false) => f.write_str("false"),
            Json::Number(value) => {
                if value.is_finite() {
                    // Rust's Display never rides exponent form for f64 —
                    // the output is always a valid JSON decimal; whole
                    // values print without a fraction.
                    write!(f, "{value}")
                } else {
                    // The JSON.stringify posture: non-finite rides null.
                    f.write_str("null")
                }
            }
            Json::String(text) => {
                f.write_str("\"")?;
                write_escaped_string(f, text)?;
                f.write_str("\"")
            }
            Json::Array(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Json::Object(members) => {
                f.write_str("{")?;
                for (index, (name, value)) in members.iter().enumerate() {
                    if index > 0 {
                        f.write_str(",")?;
                    }
                    f.write_str("\"")?;
                    write_escaped_string(f, name)?;
                    write!(f, "\":{value}")?;
                }
                f.write_str("}")
            }
        }
    }
}

/// Writes a string's contents with the JSON escapes (the forward slash
/// rides unescaped — the grammar allows it; control characters ride
/// lower-case `\u00XX`).
fn write_escaped_string(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    for character in text.chars() {
        match character {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            '\u{8}' => f.write_str("\\b")?,
            '\u{c}' => f.write_str("\\f")?,
            control if control < '\u{20}' => write!(f, "\\u{:04x}", control as u32)?,
            plain => write!(f, "{plain}")?,
        }
    }
    Ok(())
}

/// The byte-level parser (the grammar state machine — one value per
/// pass; the listener frames complete messages first).
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    /// The byte at the cursor (`None` at the input end).
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Consumes and returns the byte at the cursor.
    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    /// Consumes the JSON whitespace set (space, tab, CR, LF).
    fn skip_whitespace(&mut self) {
        while matches!(
            self.peek(),
            Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            self.pos += 1;
        }
    }

    /// Parses one value (the depth-gated entry).
    fn parse_value(&mut self) -> Result<Json, JsonError> {
        if self.depth >= MAX_NESTING_DEPTH {
            return Err(JsonError::DepthExceeded);
        }
        self.depth += 1;
        let value = self.parse_value_inner();
        self.depth -= 1;
        value
    }

    /// The value dispatch (the grammar's start positions).
    fn parse_value_inner(&mut self) -> Result<Json, JsonError> {
        match self.peek() {
            None => Err(JsonError::UnexpectedEnd),
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(Json::String(self.parse_string()?)),
            Some(b't') => self.parse_literal(b"true", Json::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", Json::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", Json::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(_) => Err(JsonError::InvalidLiteral),
        }
    }

    /// Parses an object (the member shape: `"key"` `:` value, comma-
    /// separated; a non-string key position fails closed).
    fn parse_object(&mut self) -> Result<Json, JsonError> {
        self.pos += 1; // the '{'
        let mut members = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(members));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(JsonError::InvalidObjectKey);
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.next_byte() != Some(b':') {
                return Err(JsonError::UnexpectedCharacter);
            }
            self.skip_whitespace();
            let value = self.parse_value()?;
            members.push((key, value));
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Json::Object(members)),
                _ => return Err(JsonError::UnexpectedCharacter),
            }
        }
    }

    /// Parses an array (the element shape: value, comma-separated).
    fn parse_array(&mut self) -> Result<Json, JsonError> {
        self.pos += 1; // the '['
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_whitespace();
            items.push(self.parse_value()?);
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b']') => return Ok(Json::Array(items)),
                _ => return Err(JsonError::UnexpectedCharacter),
            }
        }
    }

    /// Parses a string (the escape grammar — the six escapes + `\uXXXX`
    /// with surrogate pairs; raw control characters fail closed).
    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.pos += 1; // the opening quote
        let mut bytes = Vec::new();
        loop {
            let Some(byte) = self.next_byte() else {
                return Err(JsonError::UnterminatedString);
            };
            match byte {
                b'"' => {
                    return String::from_utf8(bytes).map_err(|_| JsonError::InvalidUtf8);
                }
                b'\\' => {
                    let Some(escape) = self.next_byte() else {
                        return Err(JsonError::UnterminatedString);
                    };
                    match escape {
                        b'"' => bytes.push(b'"'),
                        b'\\' => bytes.push(b'\\'),
                        b'/' => bytes.push(b'/'),
                        b'b' => bytes.push(0x08),
                        b'f' => bytes.push(0x0c),
                        b'n' => bytes.push(b'\n'),
                        b'r' => bytes.push(b'\r'),
                        b't' => bytes.push(b'\t'),
                        b'u' => self.parse_unicode_escape(&mut bytes)?,
                        _ => return Err(JsonError::InvalidEscape),
                    }
                }
                control if control < 0x20 => return Err(JsonError::InvalidControlCharacter),
                plain => bytes.push(plain),
            }
        }
    }

    /// Parses one `\uXXXX` escape (the four hex digits + the surrogate
    /// pair join; a lone or mispaired surrogate fails closed).
    fn parse_unicode_escape(&mut self, bytes: &mut Vec<u8>) -> Result<(), JsonError> {
        let high = self.parse_hex4()?;
        if (0xDC00..=0xDFFF).contains(&high) {
            // A lone low surrogate (no high partner) fails closed.
            return Err(JsonError::InvalidUnicodeEscape);
        }
        if !(0xD800..=0xDBFF).contains(&high) {
            push_utf8(bytes, high);
            return Ok(());
        }
        // A high surrogate requires a low-surrogate partner.
        if self.peek() != Some(b'\\') || self.bytes.get(self.pos + 1) != Some(&b'u') {
            return Err(JsonError::InvalidUnicodeEscape);
        }
        self.pos += 2; // the `\u`
        let low = self.parse_hex4()?;
        if !(0xDC00..=0xDFFF).contains(&low) {
            return Err(JsonError::InvalidUnicodeEscape);
        }
        let combined = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
        push_utf8(bytes, combined);
        Ok(())
    }

    /// Parses four hex digits (a non-hex digit or the input end fails
    /// closed — the escape itself is broken).
    fn parse_hex4(&mut self) -> Result<u32, JsonError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let Some(byte) = self.next_byte() else {
                return Err(JsonError::InvalidUnicodeEscape);
            };
            let digit = match byte {
                b'0'..=b'9' => u32::from(byte - b'0'),
                b'a'..=b'f' => u32::from(byte - b'a') + 10,
                b'A'..=b'F' => u32::from(byte - b'A') + 10,
                _ => return Err(JsonError::InvalidUnicodeEscape),
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }

    /// Parses a number (the JSON grammar: an optional sign, an integer
    /// part, an optional fraction, an optional exponent; truncation
    /// inside the grammar rides [`JsonError::UnexpectedEnd`], a
    /// mid-grammar character break rides [`JsonError::InvalidNumber`]).
    fn parse_number(&mut self) -> Result<Json, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // The integer part.
        match self.peek() {
            None => return Err(JsonError::UnexpectedEnd),
            Some(b'0') => {
                self.pos += 1;
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            Some(_) => return Err(JsonError::InvalidNumber),
        }
        // The optional fraction.
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(match self.peek() {
                    None => JsonError::UnexpectedEnd,
                    Some(_) => JsonError::InvalidNumber,
                });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        // The optional exponent.
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(match self.peek() {
                    None => JsonError::UnexpectedEnd,
                    Some(_) => JsonError::InvalidNumber,
                });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| JsonError::InvalidUtf8)?;
        let value: f64 = text.parse().map_err(|_| JsonError::InvalidNumber)?;
        Ok(Json::Number(value))
    }

    /// Parses one of the three literals (a mismatch or a truncation
    /// rides [`JsonError::InvalidLiteral`]).
    fn parse_literal(&mut self, expected: &[u8], value: Json) -> Result<Json, JsonError> {
        for expected_byte in expected {
            if self.next_byte() != Some(*expected_byte) {
                return Err(JsonError::InvalidLiteral);
            }
        }
        Ok(value)
    }
}

/// Appends a code point to the collected bytes as UTF-8.
fn push_utf8(bytes: &mut Vec<u8>, code_point: u32) {
    // The grammar gates every code point into the valid range (the
    // surrogate join lands in 0x10000..=0x10FFFF); the debug assert is
    // the tripwire — the gate never fires.
    debug_assert!(
        char::from_u32(code_point).is_some(),
        "the grammar gated an invalid code point"
    );
    if let Some(character) = char::from_u32(code_point) {
        let mut buffer = [0u8; 4];
        let encoded = character.encode_utf8(&mut buffer);
        bytes.extend_from_slice(encoded.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses and expects success.
    fn ok(input: &str) -> Json {
        Json::parse(input).unwrap_or_else(|err| panic!("the parse of {input:?} failed: {err}"))
    }

    /// Parses and expects the named failure variant.
    fn err(input: &str) -> JsonError {
        match Json::parse(input) {
            Ok(value) => panic!("the parse of {input:?} unexpectedly succeeded: {value:?}"),
            Err(err) => err,
        }
    }

    #[test]
    fn should_parse_an_object_when_members_ride() {
        let value = ok(r#"{"a":1,"b":"x"}"#);
        assert!(matches!(value, Json::Object(ref members) if members.len() == 2));
        assert_eq!(value.get("a"), Some(&Json::Number(1.0)));
        assert_eq!(value.get("b"), Some(&Json::String("x".to_owned())));
        assert_eq!(value.get("c"), None);
    }

    #[test]
    fn should_parse_empty_containers_when_they_are_empty() {
        assert!(matches!(ok("{}"), Json::Object(ref m) if m.is_empty()));
        assert!(matches!(ok("[]"), Json::Array(ref a) if a.is_empty()));
    }

    #[test]
    fn should_parse_nested_structures_when_containers_nest() {
        let value = ok(r#"{"a":[1,{"b":null},[]],"c":{}}"#);
        let inner = value
            .get("a")
            .and_then(Json::as_array)
            .expect("array rides");
        assert_eq!(inner.len(), 3);
        assert!(matches!(inner[1], Json::Object(_)));
    }

    #[test]
    fn should_parse_the_escapes_when_strings_carry_them() {
        let value = ok(r#""a\"b\\c\/d\be\ff\ng\rh\ti""#);
        assert_eq!(value.as_str(), Some("a\"b\\c/d\u{8}e\u{c}f\ng\rh\ti"));
    }

    #[test]
    fn should_parse_a_bmp_unicode_escape_when_it_ride() {
        assert_eq!(ok("\"\\u0041\"").as_str(), Some("A"));
        assert_eq!(ok("\"\\u00e9\"").as_str(), Some("\u{e9}"));
    }

    #[test]
    fn should_join_a_surrogate_pair_when_two_escapes_nest() {
        // U+1F309 (bridge at night) rides as the UTF-8 pair.
        let value = ok("\"\\uD83C\\uDF09\"");
        assert_eq!(value.as_str(), Some("\u{1F309}"));
    }

    #[test]
    fn should_parse_numbers_when_the_shapes_ride() {
        assert_eq!(ok("0"), Json::Number(0.0));
        assert_eq!(ok("-1"), Json::Number(-1.0));
        assert_eq!(ok("2.5"), Json::Number(2.5));
        assert_eq!(ok("1e3"), Json::Number(1000.0));
        assert_eq!(ok("-2.5E-2"), Json::Number(-0.025));
        assert_eq!(ok("123"), Json::Number(123.0));
    }

    #[test]
    fn should_parse_literals_when_booleans_and_null_ride() {
        assert_eq!(ok("true"), Json::Bool(true));
        assert_eq!(ok("false"), Json::Bool(false));
        assert!(ok("null").is_null());
    }

    #[test]
    fn should_tolerate_json_whitespace_when_it_surrounds_a_value() {
        assert_eq!(
            ok("  \t\r\n {\"a\":1} \n ").get("a"),
            Some(&Json::Number(1.0))
        );
    }

    #[test]
    fn should_fail_closed_when_input_is_empty() {
        assert!(matches!(err(""), JsonError::UnexpectedEnd));
        assert!(matches!(err("   "), JsonError::UnexpectedEnd));
    }

    #[test]
    fn should_fail_closed_when_trailing_characters_ride() {
        assert!(matches!(err("{\"a\":1} x"), JsonError::TrailingCharacters));
        assert!(matches!(err("1 2"), JsonError::TrailingCharacters));
    }

    #[test]
    fn should_fail_closed_when_a_string_is_unterminated() {
        assert!(matches!(err("\"abc"), JsonError::UnterminatedString));
        assert!(matches!(err("\"abc\\ndef"), JsonError::UnterminatedString));
    }

    #[test]
    fn should_fail_closed_when_an_escape_is_unknown() {
        assert!(matches!(err("\"\\q\""), JsonError::InvalidEscape));
    }

    #[test]
    fn should_fail_closed_when_a_unicode_escape_is_malformed() {
        // Two hex digits then the closing quote — the third read is not hex.
        assert!(matches!(err("\"\\u00\""), JsonError::InvalidUnicodeEscape));
        assert!(matches!(
            err("\"\\uZZZZ\""),
            JsonError::InvalidUnicodeEscape
        ));
    }

    #[test]
    fn should_fail_closed_when_a_lone_surrogate_ride() {
        // A high surrogate with no low-surrogate partner fails closed.
        assert!(matches!(
            err("\"\\uD83C\""),
            JsonError::InvalidUnicodeEscape
        ));
        // A low surrogate with no high partner fails closed.
        assert!(matches!(
            err("\"\\uDF09\""),
            JsonError::InvalidUnicodeEscape
        ));
    }

    #[test]
    fn should_fail_closed_when_a_raw_control_character_ride_a_string() {
        let input = format!("\"a{}b\"", char::from(0x01u8));
        assert!(matches!(err(&input), JsonError::InvalidControlCharacter));
    }

    #[test]
    fn should_fail_closed_when_a_number_shape_is_invalid() {
        // `+` and `.` cannot start a value at all.
        assert!(matches!(err("+1"), JsonError::InvalidLiteral));
        assert!(matches!(err(".5"), JsonError::InvalidLiteral));
        // Truncation inside the number grammar rides UnexpectedEnd.
        assert!(matches!(err("-"), JsonError::UnexpectedEnd));
        assert!(matches!(err("1."), JsonError::UnexpectedEnd));
        assert!(matches!(err("1e"), JsonError::UnexpectedEnd));
        // A mid-number character that breaks the grammar fails closed.
        assert!(matches!(err("1..2"), JsonError::InvalidNumber));
        assert!(matches!(err("1e+x"), JsonError::InvalidNumber));
        // `01` parses the `0`, then the `1` rides as trailing characters.
        assert!(matches!(err("01"), JsonError::TrailingCharacters));
    }

    #[test]
    fn should_fail_closed_when_a_literal_is_unknown() {
        assert!(matches!(err("tru"), JsonError::InvalidLiteral));
        assert!(matches!(err("nul"), JsonError::InvalidLiteral));
        assert!(matches!(err("hello"), JsonError::InvalidLiteral));
    }

    #[test]
    fn should_fail_closed_when_an_object_key_is_not_a_string() {
        assert!(matches!(err("{a:1}"), JsonError::InvalidObjectKey));
        assert!(matches!(err("{1:2}"), JsonError::InvalidObjectKey));
    }

    #[test]
    fn should_fail_closed_when_a_value_is_missing() {
        assert!(matches!(err("{\"a\":}"), JsonError::InvalidLiteral));
        assert!(matches!(err("[1,]"), JsonError::InvalidLiteral));
    }

    #[test]
    fn should_fail_closed_when_nesting_exceeds_the_cap() {
        let deep = "[".repeat(100) + &"]".repeat(100);
        assert!(matches!(err(&deep), JsonError::DepthExceeded));
        // One below the cap parses (the cap is the constant — depth 60).
        let shallow = "[".repeat(60) + &"]".repeat(60);
        assert!(Json::parse(&shallow).is_ok());
    }

    #[test]
    fn should_round_trip_a_mixed_document_when_serialize_parse_cycle() {
        let document = ok(
            r#"{"name":"rowser","tools":[{"name":"navigate"},{"count":3,"flag":true}],"empty":{},"arr":[],"nul":null}"#,
        );
        let serialized = document.to_string();
        assert_eq!(ok(&serialized), document);
    }

    #[test]
    fn should_escape_strings_when_special_characters_ride() {
        let value = Json::String("a\"b\\c\nd\re\tf\0g\x01h".to_owned());
        assert_eq!(
            value.to_string(),
            "\"a\\\"b\\\\c\\nd\\re\\tf\\u0000g\\u0001h\""
        );
        // The forward slash rides unescaped (the JSON grammar allows it).
        assert_eq!(Json::String("a/b".to_owned()).to_string(), "\"a/b\"");
    }

    #[test]
    fn should_format_numbers_without_a_fraction_when_values_are_whole() {
        assert_eq!(Json::Number(2.0).to_string(), "2");
        assert_eq!(Json::Number(-3.0).to_string(), "-3");
        assert_eq!(Json::Number(2.5).to_string(), "2.5");
        assert_eq!(Json::Number(0.1).to_string(), "0.1");
        assert_eq!(Json::Number(0.0).to_string(), "0");
    }

    #[test]
    fn should_serialize_non_finite_numbers_as_null_when_they_ride() {
        assert_eq!(Json::Number(f64::NAN).to_string(), "null");
        assert_eq!(Json::Number(f64::INFINITY).to_string(), "null");
        assert_eq!(Json::Number(f64::NEG_INFINITY).to_string(), "null");
    }

    #[test]
    fn should_serialize_containers_when_nesting_rides() {
        let value = Json::Array(vec![
            Json::Object(vec![("a".to_owned(), Json::Number(1.0))]),
            Json::Array(vec![]),
        ]);
        assert_eq!(value.to_string(), "[{\"a\":1},[]]");
    }

    #[test]
    fn should_read_an_unsigned_integer_when_a_whole_number_ride() {
        assert_eq!(Json::Number(3.0).as_u64(), Some(3));
        assert_eq!(Json::Number(0.0).as_u64(), Some(0));
        assert_eq!(Json::Number(3.5).as_u64(), None);
        assert_eq!(Json::Number(-1.0).as_u64(), None);
        assert_eq!(Json::Number(f64::NAN).as_u64(), None);
        assert_eq!(Json::Number(1e30).as_u64(), None);
        assert_eq!(Json::Bool(true).as_u64(), None);
    }

    #[test]
    fn should_fail_closed_when_a_separator_is_missing() {
        // The member comma, the key/value colon, and the element comma
        // all ride the structural-violation variant.
        assert!(matches!(
            err("{\"a\":1 \"b\":2}"),
            JsonError::UnexpectedCharacter
        ));
        assert!(matches!(err("{\"a\" 1}"), JsonError::UnexpectedCharacter));
        assert!(matches!(err("[1 2]"), JsonError::UnexpectedCharacter));
    }

    #[test]
    fn should_read_the_strict_types_when_the_helpers_ride() {
        assert_eq!(Json::String("x".to_owned()).as_str(), Some("x"));
        assert_eq!(Json::Number(1.0).as_str(), None);
        assert_eq!(Json::Bool(true).as_bool(), Some(true));
        assert_eq!(Json::Bool(false).as_bool(), Some(false));
        assert_eq!(Json::Null.as_bool(), None);
        assert!(Json::Null.is_null());
        assert!(!Json::Bool(false).is_null());
    }
}
