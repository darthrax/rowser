//! Typed CSS values: the seam between `rowser-css`' raw declaration strings
//! (D33 keeps values raw) and the layout engine's numeric box model.
//!
//! v0 subset (leg 15, D34): lengths (`px`, unitless zero/numbers, `%`,
//! `auto`), colors (`#rgb`/`#rrggbb`, a small named set, `rgb()`), the
//! 1–4-value box-side shorthand (margin/padding), and the `border`
//! shorthand (`<width> || <style> || <color>`). Anything else (other units,
//! `calc()`, gradients, longhand border properties) parses to `None` and the
//! declaration drops — the engine's lenient "render what is parseable"
//! posture (D32/D33).

use rowser_render::Color;

/// A CSS length value: absolute (`px`), relative (`%` of the containing
/// block), or `auto`.
///
/// `Percent` stores the CSS number (`50%` is `Percent(50.0)`); resolution
/// divides by 100. Unitless numbers parse as `Px` (lenient v0 recovery; CSS
/// only allows unitless zero for lengths).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// The `auto` keyword (resolves to 0 in v0 box layout).
    Auto,
    /// An absolute length in px.
    Px(f32),
    /// A percentage of the containing block's width (see [`Length`]).
    Percent(f32),
}

impl Length {
    /// Resolves the length against a containing-block width in px: `Px` is
    /// the value, `Percent` is `percent / 100 × containing_width`, and
    /// `Auto` resolves to 0 (v0: no auto sizing here; the flex algorithm
    /// measures auto bases separately, leg 44).
    #[must_use]
    pub fn resolve(self, containing_width: f32) -> f32 {
        match self {
            Self::Px(value) => value,
            Self::Percent(percent) => percent / 100.0 * containing_width,
            Self::Auto => 0.0,
        }
    }
}

/// One of the four sides of a box (margin/padding/border shorthand order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The top side.
    Top,
    /// The right side.
    Right,
    /// The bottom side.
    Bottom,
    /// The left side.
    Left,
}

/// Four [`Length`] values in CSS shorthand order (top, right, bottom, left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sides {
    /// The top side.
    pub top: Length,
    /// The right side.
    pub right: Length,
    /// The bottom side.
    pub bottom: Length,
    /// The left side.
    pub left: Length,
}

impl Sides {
    /// Builds `Sides` with the same [`Length`] on all four sides.
    #[must_use]
    pub const fn all(length: Length) -> Self {
        Self {
            top: length,
            right: length,
            bottom: length,
            left: length,
        }
    }

    /// Returns the [`Length`] of `side`.
    #[must_use]
    pub const fn get(self, side: Side) -> Length {
        match side {
            Side::Top => self.top,
            Side::Right => self.right,
            Side::Bottom => self.bottom,
            Side::Left => self.left,
        }
    }

    /// Resolves one side's [`Length`] against a containing-block width in px.
    ///
    /// `Px` is the value; `Percent` is `percent / 100 × containing_width`;
    /// `Auto` resolves to 0 (v0: no auto-centering of block margins, D34).
    #[must_use]
    pub fn resolve(&self, side: Side, containing_width: f32) -> f32 {
        self.get(side).resolve(containing_width)
    }

    /// Expands a 1–4-value CSS shorthand (`margin`/`padding` semantics) into
    /// four sides; more than four values is rejected (`None`).
    #[must_use]
    pub fn from_shorthand(values: &[Length]) -> Option<Self> {
        match values {
            [only] => Some(Self::all(*only)),
            [vertical, horizontal] => Some(Self {
                top: *vertical,
                right: *horizontal,
                bottom: *vertical,
                left: *horizontal,
            }),
            [top, horizontal, bottom] => Some(Self {
                top: *top,
                right: *horizontal,
                bottom: *bottom,
                left: *horizontal,
            }),
            [top, right, bottom, left] => Some(Self {
                top: *top,
                right: *right,
                bottom: *bottom,
                left: *left,
            }),
            _ => None,
        }
    }
}

/// A border style (v0 subset, D34): only `solid` draws; every other keyword
/// parses to [`BorderStyle::None`] (no border painted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BorderStyle {
    /// No border (`none` and every unsupported keyword).
    #[default]
    None,
    /// A solid border (`solid`).
    Solid,
}

/// Parses one CSS length token: `auto`, `<number>px`, `<number>%`, or a
/// unitless number (lenient v0; see [`Length`]). Returns `None` for anything
/// else (other units, `calc()`, garbage) or non-finite numbers.
#[must_use]
pub fn parse_length(text: &str) -> Option<Length> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Some(Length::Auto);
    }
    if let Some(number) = text.strip_suffix("px") {
        return finite(number.parse().ok()).map(Length::Px);
    }
    if let Some(number) = text.strip_suffix('%') {
        return finite(number.parse().ok()).map(Length::Percent);
    }
    // Lenient v0: a bare number is a px length (CSS only allows unitless
    // zero, but dropping every unitless value would reject `margin: 0`).
    finite(text.parse().ok()).map(Length::Px)
}

/// Parses a color token: `#rgb`/`#rrggbb` hex, the small v0 named set
/// (black/white/red/green/blue/transparent), or `rgb(r, g, b)` with
/// 0–255 components. Returns `None` for anything else (longhands aside,
/// `rgba()`, `hsl()`, the full 148-name table — D34 refinements).
#[must_use]
pub fn parse_color(text: &str) -> Option<Color> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    match text.to_ascii_lowercase().as_str() {
        "black" => return Some(Color::new(0, 0, 0, 255)),
        "white" => return Some(Color::new(255, 255, 255, 255)),
        "red" => return Some(Color::new(255, 0, 0, 255)),
        "green" => return Some(Color::new(0, 128, 0, 255)),
        "blue" => return Some(Color::new(0, 0, 255, 255)),
        "transparent" => return Some(Color::TRANSPARENT),
        _ => {}
    }
    let inner = text
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))?;
    let mut components = inner.split(',');
    let rgb = (
        parse_component(components.next()?)?,
        parse_component(components.next()?)?,
        parse_component(components.next()?)?,
    );
    if components.next().is_some() {
        return None; // rgb() takes exactly three components.
    }
    Some(Color::new(rgb.0, rgb.1, rgb.2, 255))
}

/// Parses a whitespace-separated 1–4-value box-side list (margin/padding
/// shorthand). Returns `None` for zero values, more than four, or any value
/// that is not a [`parse_length`].
#[must_use]
pub fn parse_side_list(text: &str) -> Option<Sides> {
    let values: Option<Vec<Length>> = text.split_ascii_whitespace().map(parse_length).collect();
    Sides::from_shorthand(&values?)
}

/// The `flex` shorthand's v0 subset: the item's grow factor and its
/// flex-basis (leg 44). `flex-shrink` is not stored in v0 — the algorithm
/// grows free space but never shrinks overflowing items (recorded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexShorthand {
    /// The `flex-grow` factor (0 = no share of free space).
    pub grow: f32,
    /// The `flex-basis` (the item's starting main size).
    pub basis: Length,
}

/// Parses the `flex` shorthand's v0 subset: one token (`<number>`, `auto`,
/// `none`, or a length), two tokens (`<number> <length|auto>`), or three
/// tokens (`<number> <number> <length|auto>` — the middle shrink factor is
/// accepted and ignored). A bare number means `flex-grow: <number>` with a
/// zero basis; `auto` means grow 1 with an auto basis; `none` means grow 0
/// with an auto basis; a length means grow 1 with that basis. Returns
/// `None` for negative grow factors, malformed token counts, or unknown
/// tokens — the declaration then drops (the engine's recovery posture).
#[must_use]
pub fn parse_flex_shorthand(text: &str) -> Option<FlexShorthand> {
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    match tokens.len() {
        0 => None,
        1 => {
            let token = tokens[0];
            if token.eq_ignore_ascii_case("auto") {
                Some(FlexShorthand {
                    grow: 1.0,
                    basis: Length::Auto,
                })
            } else if token.eq_ignore_ascii_case("none") {
                Some(FlexShorthand {
                    grow: 0.0,
                    basis: Length::Auto,
                })
            } else if let Ok(grow) = token.parse::<f32>() {
                // A bare number is flex-grow (CSS's unitless zero is also
                // a length, but `flex: 0` means grow 0, not a 0px basis).
                non_negative_grow(grow).map(|grow| FlexShorthand {
                    grow,
                    basis: Length::Px(0.0),
                })
            } else {
                parse_length(token).map(|length| FlexShorthand {
                    grow: 1.0,
                    basis: length,
                })
            }
        }
        2 | 3 => {
            // The first token is the grow factor; the last is the basis.
            // A two-token form omits the (ignored) shrink factor.
            let grow = tokens[0].parse().ok()?;
            let grow = non_negative_grow(grow)?;
            let basis = parse_flex_basis(tokens[tokens.len() - 1])?;
            Some(FlexShorthand { grow, basis })
        }
        _ => None,
    }
}

/// Parses one `flex-basis` token: `auto` or a length.
fn parse_flex_basis(text: &str) -> Option<Length> {
    if text.eq_ignore_ascii_case("auto") {
        Some(Length::Auto)
    } else {
        parse_length(text)
    }
}

/// Keeps only finite, non-negative grow factors.
fn non_negative_grow(value: f32) -> Option<f32> {
    finite(Some(value)).filter(|value| *value >= 0.0)
}

/// Parses the `border` shorthand: any order of one `<line-width>`, one
/// `<border-style>` (`solid`/`none`), and one color; at least one token is
/// required. Unrecognized tokens reject the whole declaration. Missing
/// parts take v0 defaults: width 0, style `None`, color black.
#[must_use]
pub fn parse_border_shorthand(text: &str) -> Option<(Sides, BorderStyle, Color)> {
    let mut width = None;
    let mut style = None;
    let mut color = None;
    let mut tokens = 0;
    for token in text.split_ascii_whitespace() {
        tokens += 1;
        if let Some(length) = parse_length(token) {
            if width.is_some() {
                return None; // Two lengths: invalid shorthand.
            }
            width = Some(length);
        } else if token.eq_ignore_ascii_case("solid") || token.eq_ignore_ascii_case("none") {
            if style.is_some() {
                return None;
            }
            style = Some(if token.eq_ignore_ascii_case("solid") {
                BorderStyle::Solid
            } else {
                BorderStyle::None
            });
        } else {
            // Unrecognized token: drop the declaration (only a color can
            // still land here).
            if color.is_some() {
                return None;
            }
            color = Some(parse_color(token)?);
        }
    }
    if tokens == 0 {
        return None;
    }
    Some((
        Sides::all(width.unwrap_or(Length::Px(0.0))),
        style.unwrap_or_default(),
        color.unwrap_or(Color::BLACK),
    ))
}

/// Parses a bare hex digit run (no `#`): 3 digits expand per digit (`f` →
/// `ff`), 6 digits are pairs; anything else (including 4/8-digit forms and
/// non-hex characters) is `None`.
fn parse_hex_color(hex: &str) -> Option<Color> {
    let expand = |digit: u8| digit * 17; // 0xf → 0xff
    match hex.len() {
        3 => {
            let digits = hex_bytes(hex)?;
            Some(Color::new(
                expand(digits[0]),
                expand(digits[1]),
                expand(digits[2]),
                255,
            ))
        }
        6 => {
            let digits = hex_bytes(hex)?;
            Some(Color::new(
                digits[0] << 4 | digits[1],
                digits[2] << 4 | digits[3],
                digits[4] << 4 | digits[5],
                255,
            ))
        }
        _ => None,
    }
}

/// Decodes a hex digit run into nibble values; `None` on non-hex input.
fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    hex.chars()
        .map(|ch| match ch.to_ascii_lowercase() {
            '0'..='9' => Some(ch as u8 - b'0'),
            'a'..='f' => Some(ch as u8 - b'a' + 10),
            _ => None,
        })
        .collect()
}

/// Parses one `rgb()` component: a finite 0–255 integer.
fn parse_component(text: &str) -> Option<u8> {
    let value: u8 = text.trim().parse().ok()?;
    Some(value)
}

/// Keeps only finite numbers (NaN/inf reject).
fn finite(value: Option<f32>) -> Option<f32> {
    value.filter(|v| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_px_lengths() {
        assert_eq!(parse_length("20px"), Some(Length::Px(20.0)));
        assert_eq!(parse_length(" 2.5px "), Some(Length::Px(2.5)));
        assert_eq!(parse_length("-3px"), Some(Length::Px(-3.0)));
    }

    #[test]
    fn should_parse_percent_and_auto_lengths() {
        assert_eq!(parse_length("50%"), Some(Length::Percent(50.0)));
        assert_eq!(parse_length("auto"), Some(Length::Auto));
        assert_eq!(parse_length("AUTO"), Some(Length::Auto));
    }

    #[test]
    fn should_parse_unitless_numbers_as_px_leniently() {
        assert_eq!(parse_length("0"), Some(Length::Px(0.0)));
        assert_eq!(parse_length("12"), Some(Length::Px(12.0)));
    }

    #[test]
    fn should_reject_unsupported_and_non_finite_lengths() {
        assert_eq!(parse_length("2em"), None);
        assert_eq!(parse_length("calc(1px + 2px)"), None);
        assert_eq!(parse_length(""), None);
        assert_eq!(parse_length("NaNpx"), None);
        assert_eq!(parse_length("inf%"), None);
    }

    #[test]
    fn should_resolve_sides_against_containing_width() {
        let sides = Sides {
            top: Length::Px(10.0),
            right: Length::Percent(50.0),
            bottom: Length::Auto,
            left: Length::Px(20.0),
        };
        assert_eq!(sides.resolve(Side::Top, 640.0), 10.0);
        assert_eq!(sides.resolve(Side::Right, 640.0), 320.0);
        assert_eq!(sides.resolve(Side::Bottom, 640.0), 0.0);
        assert_eq!(sides.resolve(Side::Left, 640.0), 20.0);
    }

    #[test]
    fn should_expand_1_to_4_value_side_shorthands() {
        let px = Length::Px(1.0);
        assert_eq!(
            Sides::from_shorthand(&[px]),
            Some(Sides::all(px)),
            "one value fills all sides"
        );
        assert_eq!(
            Sides::from_shorthand(&[Length::Px(1.0), Length::Px(2.0)]),
            Some(Sides {
                top: Length::Px(1.0),
                right: Length::Px(2.0),
                bottom: Length::Px(1.0),
                left: Length::Px(2.0),
            }),
            "two values: vertical, horizontal"
        );
        assert_eq!(
            Sides::from_shorthand(&[Length::Px(1.0), Length::Px(2.0), Length::Px(3.0)]),
            Some(Sides {
                top: Length::Px(1.0),
                right: Length::Px(2.0),
                bottom: Length::Px(3.0),
                left: Length::Px(2.0),
            }),
            "three values: top, horizontal, bottom"
        );
        assert_eq!(
            Sides::from_shorthand(&[
                Length::Px(1.0),
                Length::Px(2.0),
                Length::Px(3.0),
                Length::Px(4.0)
            ]),
            Some(Sides {
                top: Length::Px(1.0),
                right: Length::Px(2.0),
                bottom: Length::Px(3.0),
                left: Length::Px(4.0),
            }),
            "four values: clockwise"
        );
        assert_eq!(Sides::from_shorthand(&[]), None, "no values");
        assert_eq!(
            Sides::from_shorthand(&[px, px, px, px, px]),
            None,
            "more than four values"
        );
    }

    #[test]
    fn should_parse_side_lists() {
        assert_eq!(
            parse_side_list("20px"),
            Some(Sides::all(Length::Px(20.0))),
            "styles.html's `margin: 20px`"
        );
        assert_eq!(
            parse_side_list("10px 5%"),
            Some(Sides {
                top: Length::Px(10.0),
                right: Length::Percent(5.0),
                bottom: Length::Px(10.0),
                left: Length::Percent(5.0),
            })
        );
        assert_eq!(parse_side_list("nope"), None);
        assert_eq!(parse_side_list(""), None);
    }

    #[test]
    fn should_parse_flex_shorthand_forms() {
        assert_eq!(
            parse_flex_shorthand("1"),
            Some(FlexShorthand {
                grow: 1.0,
                basis: Length::Px(0.0)
            })
        );
        assert_eq!(
            parse_flex_shorthand("0"),
            Some(FlexShorthand {
                grow: 0.0,
                basis: Length::Px(0.0)
            })
        );
        assert_eq!(
            parse_flex_shorthand("auto"),
            Some(FlexShorthand {
                grow: 1.0,
                basis: Length::Auto
            })
        );
        assert_eq!(
            parse_flex_shorthand("none"),
            Some(FlexShorthand {
                grow: 0.0,
                basis: Length::Auto
            })
        );
        assert_eq!(
            parse_flex_shorthand("120px"),
            Some(FlexShorthand {
                grow: 1.0,
                basis: Length::Px(120.0)
            })
        );
        assert_eq!(
            parse_flex_shorthand("2 2 25%"),
            Some(FlexShorthand {
                grow: 2.0,
                basis: Length::Percent(25.0)
            }),
            "the middle shrink factor is accepted and ignored"
        );
        assert_eq!(parse_flex_shorthand("-1"), None, "negative grow");
        assert_eq!(parse_flex_shorthand("1 nope"), None, "an unknown basis");
        assert_eq!(parse_flex_shorthand("1 2 3 4"), None, "too many tokens");
        assert_eq!(parse_flex_shorthand(""), None, "no tokens");
    }

    #[test]
    fn should_resolve_lengths_against_a_containing_width() {
        assert_eq!(Length::Px(12.0).resolve(640.0), 12.0);
        assert_eq!(Length::Percent(50.0).resolve(640.0), 320.0);
        assert_eq!(Length::Auto.resolve(640.0), 0.0);
    }

    #[test]
    fn should_parse_hex_colors() {
        assert_eq!(
            parse_color("#333"),
            Some(Color::new(0x33, 0x33, 0x33, 255)),
            "3-digit expansion"
        );
        assert_eq!(
            parse_color("#eef"),
            Some(Color::new(0xee, 0xee, 0xff, 255)),
            "styles.html's background"
        );
        assert_eq!(
            parse_color("#a00"),
            Some(Color::new(0xaa, 0x00, 0x00, 255)),
            "styles.html's highlight color"
        );
        assert_eq!(
            parse_color("#1a2b3c"),
            Some(Color::new(0x1a, 0x2b, 0x3c, 255))
        );
        assert_eq!(parse_color("#1234"), None, "4-digit hex unsupported in v0");
        assert_eq!(parse_color("#ggg"), None);
        assert_eq!(parse_color("#12345"), None);
    }

    #[test]
    fn should_parse_named_and_functional_colors() {
        assert_eq!(parse_color("transparent"), Some(Color::TRANSPARENT));
        assert_eq!(parse_color("BLACK"), Some(Color::BLACK));
        assert_eq!(parse_color("red"), Some(Color::new(255, 0, 0, 255)));
        assert_eq!(parse_color("rgb(1, 2, 3)"), Some(Color::new(1, 2, 3, 255)));
        assert_eq!(
            parse_color("rgb(256, 0, 0)"),
            None,
            "component out of range"
        );
        assert_eq!(parse_color("rgb(1, 2)"), None, "too few components");
        assert_eq!(parse_color("rgb(1, 2, 3, 4)"), None, "too many components");
        assert_eq!(parse_color("notacolor"), None);
    }

    #[test]
    fn should_parse_border_shorthand_in_any_token_order() {
        assert_eq!(
            parse_border_shorthand("2px solid #333"),
            Some((
                Sides::all(Length::Px(2.0)),
                BorderStyle::Solid,
                Color::new(0x33, 0x33, 0x33, 255),
            )),
            "styles.html's `border: 2px solid #333`"
        );
        assert_eq!(
            parse_border_shorthand("#333 2px solid"),
            Some((
                Sides::all(Length::Px(2.0)),
                BorderStyle::Solid,
                Color::new(0x33, 0x33, 0x33, 255),
            )),
            "token order does not matter"
        );
        assert_eq!(
            parse_border_shorthand("solid"),
            Some((
                Sides::all(Length::Px(0.0)),
                BorderStyle::Solid,
                Color::BLACK,
            )),
            "missing parts take v0 defaults"
        );
        assert_eq!(parse_border_shorthand("2px 3px solid"), None, "two lengths");
        assert_eq!(
            parse_border_shorthand("2px solid dashed"),
            None,
            "unknown style token"
        );
        assert_eq!(parse_border_shorthand(""), None, "no tokens");
    }
}
