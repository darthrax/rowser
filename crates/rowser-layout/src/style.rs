//! Computed box style: the per-element style the box tree and layout consume
//! (leg 15, D34).
//!
//! [`compute_style`] resolves one element's style: CSS initial values, then
//! the tag's default `display` (a small v0 block/inline table — no UA
//! stylesheet), then the v0 inherited properties from the parent's computed
//! style (color, font size/weight/family), then the element's cascade-
//! resolved declarations — the sheet's plus the `style` attribute's inline
//! declaration list (leg 80, D88) — via
//! [`BoxStyle::apply`]. Values are typed here (see [`crate::values`]);
//! unsupported declarations drop leniently.

use rowser_css::{Stylesheet, parse_declaration_list, resolved_declarations_with_inline};
use rowser_dom::Element;
use rowser_render::Color;

use crate::values::{
    BorderStyle, Length, Sides, Track, parse_border_shorthand, parse_color, parse_flex_shorthand,
    parse_length, parse_side_list, parse_track_list,
};

/// The CSS `display` values v0 recognizes (D34; the table roles land at
/// leg 43, D51; flex at leg 44, D52; grid at leg 45, D53).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    /// Block-level box (the v0 default for most HTML tags).
    Block,
    /// Inline-level box (flattened into its block's inline content in v0).
    Inline,
    /// `none`: the element and its subtree leave the box tree.
    None,
    /// `flex`: flex container (leg 44, D52: one horizontal row with
    /// grown items and gaps).
    Flex,
    /// `grid`: grid container (leg 45, D53: the v0 grid algorithm —
    /// explicit column tracks, row-major auto flow, auto-sized rows).
    Grid,
    /// `table`: table container (leg 43, D51: the v0 table algorithm —
    /// equal columns, no spanning).
    Table,
    /// `table-row-group`: a group of rows (`thead`/`tbody`/`tfoot`) —
    /// transparent to the table flow, which expands it to its rows.
    TableRowGroup,
    /// `table-row`: a row of cells, laid out as a horizontal strip.
    TableRow,
    /// `table-cell`: a cell, sized to its column's width.
    TableCell,
    /// `table-caption`: the table's caption, laid out as a block above
    /// the rows (v0 keeps it inside the table's content box).
    TableCaption,
}

/// The CSS `font-weight` values v0 distinguishes (D34: keywords only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FontWeight {
    /// `normal` (the initial value).
    #[default]
    Normal,
    /// `bold`.
    Bold,
}

/// One element's computed style: the input both the box tree ([`crate::
/// box_tree`]) and layout ([`crate::layout`]) consume.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxStyle {
    /// The element's display (tag default, overridable by CSS).
    pub display: Display,
    /// The `width` declaration (content-box width; `Auto` fills).
    pub width: Length,
    /// The `height` declaration (content-box height; `Auto` fits content).
    pub height: Length,
    /// The margin box (outside the border box).
    pub margin: Sides,
    /// The padding box (inside the border, outside the content).
    pub padding: Sides,
    /// The border width per side (painted only when [`Self::border_style`]
    /// is [`BorderStyle::Solid`]).
    pub border_width: Sides,
    /// The border style (v0: `Solid` paints, everything else does not).
    pub border_style: BorderStyle,
    /// The border color (`border` shorthand).
    pub border_color: Color,
    /// The background color (`background` shorthand, color tokens only).
    pub background: Color,
    /// The text color (inherited in v0).
    pub color: Color,
    /// The font size in px (inherited in v0; `font-size` resolution).
    pub font_size_px: f32,
    /// The font weight (inherited in v0).
    pub font_weight: FontWeight,
    /// The raw `font-family` value, if declared (inherited in v0; family
    /// matching against real faces happens at display-list glue time).
    pub font_family: Option<String>,
    /// The `flex-grow` factor of a flex item (leg 44, D52): its share of
    /// the container's free main space. 0 = no share; a flex container's
    /// own value is ignored.
    pub flex_grow: f32,
    /// The `flex-basis` of a flex item (leg 44, D52): its starting main
    /// size before free space is distributed. `Auto` falls back to the
    /// item's `width`, then its measured content width.
    pub flex_basis: Length,
    /// The container's `gap` (leg 44, D52): the space between flex items.
    /// v0 parses one length (or `normal` = 0); row/column gaps and the
    /// `gap` shorthand's two-value form are recorded refinements. The grid
    /// flow (leg 45, D53) reuses it for both the column and row gaps.
    pub gap: Length,
    /// The container's `grid-template-columns` track list (leg 45, D53):
    /// the grid's column tracks (px/%/fr/auto, `repeat()` expanded at
    /// parse time). Empty = one implicit column filling the content width
    /// (recorded v0). `grid-template-rows` is not parsed in v0 — rows are
    /// auto-sized (recorded refinement).
    pub grid_template_columns: Vec<Track>,
    /// The `position` keyword (leg 46, D54): the box's positioning scheme.
    /// `Static` flows; `Relative` flows plus offsets; `Absolute`/`Fixed`
    /// leave the flow for their containing block. Not inherited.
    pub position: Position,
    /// The `top`/`right`/`bottom`/`left` offset declarations (leg 46,
    /// D54), in [`Sides`] shorthand order. `Auto` = unspecified; the
    /// layout resolves them per the positioning scheme. Not inherited.
    pub offsets: Sides,
}

/// The `position` property (leg 46, D54): the v0 subset of CSS positioning.
///
/// `Sticky` and the overflow/fragmentation interplay are recorded
/// refinements; floats are a separate recorded gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Position {
    /// The box participates in normal flow (the initial value).
    #[default]
    Static,
    /// The box participates in normal flow, then shifts by its offsets
    /// (siblings and the cursor never see the shift).
    Relative,
    /// The box leaves normal flow and positions against its nearest
    /// positioned ancestor's padding box (or the initial containing
    /// block when there is none).
    Absolute,
    /// Like [`Position::Absolute`], but always against the initial
    /// containing block (the viewport). v0 caveat: the translate-only
    /// scroll seam moves fixed boxes with the content (recorded).
    Fixed,
}

impl Default for BoxStyle {
    /// CSS initial values (D34): `display: inline` (the tag-default table
    /// overrides it per element), auto box dimensions, zero margins/
    /// paddings/borders, transparent background, black text, 16 px normal
    /// font, no family.
    fn default() -> Self {
        Self {
            display: Display::Inline,
            width: Length::Auto,
            height: Length::Auto,
            margin: Sides::all(Length::Px(0.0)),
            padding: Sides::all(Length::Px(0.0)),
            border_width: Sides::all(Length::Px(0.0)),
            border_style: BorderStyle::None,
            border_color: Color::BLACK,
            background: Color::TRANSPARENT,
            color: Color::BLACK,
            font_size_px: 16.0,
            font_weight: FontWeight::Normal,
            font_family: None,
            flex_grow: 0.0,
            flex_basis: Length::Auto,
            gap: Length::Px(0.0),
            grid_template_columns: Vec::new(),
            position: Position::Static,
            offsets: Sides::all(Length::Auto),
        }
    }
}

impl BoxStyle {
    /// Applies one cascade-resolved declaration (`name: value`) to this
    /// style. `parent` supplies the containing context for `font-size`
    /// percentages. Unknown properties and unparsable values drop leniently
    /// (the engine's recovery posture, D32/D33/D34).
    pub fn apply(&mut self, name: &str, value: &str, parent: &BoxStyle) {
        match name {
            "display" => match value.trim().to_ascii_lowercase().as_str() {
                "block" => self.display = Display::Block,
                "inline" => self.display = Display::Inline,
                "none" => self.display = Display::None,
                "flex" => self.display = Display::Flex,
                "grid" => self.display = Display::Grid,
                "table" => self.display = Display::Table,
                "table-row-group" => self.display = Display::TableRowGroup,
                "table-row" => self.display = Display::TableRow,
                "table-cell" => self.display = Display::TableCell,
                "table-caption" => self.display = Display::TableCaption,
                _ => {}
            },
            "width" => apply_length(value, |length| self.width = length),
            "height" => apply_length(value, |length| self.height = length),
            "margin" => apply_side_list(value, |sides| self.margin = sides),
            "padding" => apply_side_list(value, |sides| self.padding = sides),
            "margin-top" => apply_length(value, |length| self.margin.top = length),
            "margin-right" => apply_length(value, |length| self.margin.right = length),
            "margin-bottom" => apply_length(value, |length| self.margin.bottom = length),
            "margin-left" => apply_length(value, |length| self.margin.left = length),
            "padding-top" => apply_length(value, |length| self.padding.top = length),
            "padding-right" => apply_length(value, |length| self.padding.right = length),
            "padding-bottom" => apply_length(value, |length| self.padding.bottom = length),
            "padding-left" => apply_length(value, |length| self.padding.left = length),
            "border" => {
                if let Some((width, style, color)) = parse_border_shorthand(value) {
                    self.border_width = width;
                    self.border_style = style;
                    self.border_color = color;
                }
            }
            "background" => apply_color(value, |color| self.background = color),
            "color" => apply_color(value, |color| self.color = color),
            "font-size" => {
                if let Some(Length::Px(size)) = parse_length(value) {
                    if size.is_finite() && size > 0.0 {
                        self.font_size_px = size;
                    }
                } else if let Some(Length::Percent(percent)) = parse_length(value) {
                    let size = parent.font_size_px * percent / 100.0;
                    if size.is_finite() && size > 0.0 {
                        self.font_size_px = size;
                    }
                }
            }
            "font-weight" => match value.trim().to_ascii_lowercase().as_str() {
                "bold" => self.font_weight = FontWeight::Bold,
                "normal" => self.font_weight = FontWeight::Normal,
                _ => {}
            },
            "font-family" => {
                let family = value.trim();
                if !family.is_empty() {
                    self.font_family = Some(family.to_owned());
                }
            }
            "flex" => {
                if let Some(flex) = parse_flex_shorthand(value) {
                    self.flex_grow = flex.grow;
                    self.flex_basis = flex.basis;
                }
            }
            "gap" => {
                if value.trim().eq_ignore_ascii_case("normal") {
                    self.gap = Length::Px(0.0);
                } else if let Some(length) = parse_length(value) {
                    self.gap = length;
                }
            }
            "grid-template-columns" => {
                if let Some(tracks) = parse_track_list(value) {
                    self.grid_template_columns = tracks;
                }
            }
            "position" => match value.trim().to_ascii_lowercase().as_str() {
                "static" => self.position = Position::Static,
                "relative" => self.position = Position::Relative,
                "absolute" => self.position = Position::Absolute,
                "fixed" => self.position = Position::Fixed,
                _ => {}
            },
            "top" => apply_length(value, |length| self.offsets.top = length),
            "right" => apply_length(value, |length| self.offsets.right = length),
            "bottom" => apply_length(value, |length| self.offsets.bottom = length),
            "left" => apply_length(value, |length| self.offsets.left = length),
            _ => {} // Unknown property: v0 applies nothing (D34).
        }
    }
}

/// Applies a parsed length through `set` when the value parses.
fn apply_length(value: &str, set: impl FnOnce(Length)) {
    if let Some(length) = parse_length(value) {
        set(length);
    }
}

/// Applies a parsed side list when the value parses.
fn apply_side_list(value: &str, set: impl FnOnce(Sides)) {
    if let Some(sides) = parse_side_list(value) {
        set(sides);
    }
}

/// Applies a parsed color when the value parses.
fn apply_color(value: &str, set: impl FnOnce(Color)) {
    if let Some(color) = parse_color(value) {
        set(color);
    }
}

/// The v0 default display for an HTML tag: block for the common block-level
/// tags, inline for everything else (the CSS initial value; D34).
#[must_use]
pub fn default_display(tag: &str) -> Display {
    /// The table tags and their v0 display roles (leg 43, D51).
    const TABLE_TAGS: &[&str] = &[
        "table", "thead", "tbody", "tfoot", "tr", "td", "th", "caption",
    ];
    const BLOCK_TAGS: &[&str] = &[
        "body",
        "div",
        "p",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "blockquote",
        "pre",
        "hr",
        "section",
        "article",
        "header",
        "footer",
        "nav",
        "main",
        "aside",
        "figure",
        "figcaption",
        "form",
        "fieldset",
        "address",
        "hgroup",
        "details",
        "summary",
        "dialog",
        // The table tags carry their display roles as tag defaults
        // (leg 43, D51); `colgroup`/`col` stay plain blocks (empty boxes
        // in v0 — the column machinery is a recorded refinement).
        "colgroup",
        "col",
    ];
    if BLOCK_TAGS.contains(&tag) {
        Display::Block
    } else if TABLE_TAGS.contains(&tag) {
        match tag {
            "table" => Display::Table,
            "thead" | "tbody" | "tfoot" => Display::TableRowGroup,
            "tr" => Display::TableRow,
            "td" | "th" => Display::TableCell,
            "caption" => Display::TableCaption,
            _ => unreachable!("TABLE_TAGS membership checked"),
        }
    } else {
        Display::Inline
    }
}

/// Computes one element's style: initial values + tag-default display +
/// v0 inherited properties from `parent` + cascade-resolved declarations
/// (D33/D34). The element's `style` attribute joins the cascade as the
/// inline tier (leg 80, D88): its declarations outrank every author normal
/// declaration and lose to every author important one; inline `!important`
/// wins over both.
#[must_use]
pub fn compute_style(
    element: &Element,
    ancestors: &[&Element],
    sheet: &Stylesheet,
    parent: &BoxStyle,
) -> BoxStyle {
    // v0 inherited properties (color, font size/weight/family) come from
    // the parent; declared values below override them.
    let mut style = BoxStyle {
        display: default_display(&element.name),
        color: parent.color,
        font_size_px: parent.font_size_px,
        font_weight: parent.font_weight,
        font_family: parent.font_family.clone(),
        ..BoxStyle::default()
    };
    // The D177 media shape (the tag defaults + the attribute hints — the
    // declaration loop below overrides in cascade order): `<video>`
    // defaults to a block box at the HTML spec's default video
    // presentation size; `<audio>` is hidden without `controls` (the
    // HTML/UA shape) and rides the controls-bar box with it. The
    // width/height attributes ride as presentational hints (integer px,
    // non-negative) between the defaults and the author cascade.
    match element.name.as_str() {
        "video" => {
            style.display = Display::Block;
            style.width = media_hint(element, "width", MEDIA_VIDEO_WIDTH);
            style.height = media_hint(element, "height", MEDIA_VIDEO_HEIGHT);
        }
        "audio" => {
            if element.attribute("controls").is_some() {
                style.display = Display::Block;
                style.width = media_hint(element, "width", MEDIA_AUDIO_WIDTH);
                style.height = media_hint(element, "height", MEDIA_BAR_HEIGHT);
            } else {
                style.display = Display::None;
            }
        }
        _ => {}
    }
    // The `style` attribute's declaration list (leg 80, D88); absent or
    // empty, the cascade is sheet-only.
    let inline = match element.attribute("style") {
        Some(value) => parse_declaration_list(value),
        None => Vec::new(),
    };
    for declaration in resolved_declarations_with_inline(element, ancestors, sheet, &inline) {
        style.apply(&declaration.name, &declaration.value, parent);
    }
    style
}

/// The D177 media default sizes (the design values): the `<video>` box
/// rides the HTML spec's default video presentation size (300x150); the
/// `<audio controls>` box rides the controls-bar height (the band's 28 px
/// aesthetic — the browser's taller audio-bar chrome is a recorded
/// refinement).
const MEDIA_VIDEO_WIDTH: f32 = 300.0;
const MEDIA_VIDEO_HEIGHT: f32 = 150.0;
const MEDIA_AUDIO_WIDTH: f32 = 300.0;
const MEDIA_BAR_HEIGHT: f32 = 28.0;

/// One media presentational hint: the `width`/`height` attribute rides as
/// a non-negative integer px length; absent or unparsable, the default
/// rides (the D177 posture — the fractional/`px`-suffixed attribute shapes
/// ride a recorded refinement).
fn media_hint(element: &Element, name: &str, default: f32) -> Length {
    match element
        .attribute(name)
        .and_then(|value| value.trim().parse::<i32>().ok())
        .filter(|value| *value >= 0)
    {
        Some(value) => Length::Px(value as f32),
        None => Length::Px(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, class: Option<&str>) -> Element {
        let attributes = match class {
            Some(class) => vec![rowser_dom::Attribute {
                name: "class".to_owned(),
                value: class.to_owned(),
            }],
            None => vec![],
        };
        Element {
            name: name.to_owned(),
            id: 0,
            attributes,
            children: vec![],
        }
    }

    #[test]
    fn should_default_to_css_initial_values() {
        let style = BoxStyle::default();
        assert_eq!(style.display, Display::Inline);
        assert_eq!(style.width, Length::Auto);
        assert_eq!(style.height, Length::Auto);
        assert_eq!(style.margin, Sides::all(Length::Px(0.0)));
        assert_eq!(style.padding, Sides::all(Length::Px(0.0)));
        assert_eq!(style.border_width, Sides::all(Length::Px(0.0)));
        assert_eq!(style.border_style, BorderStyle::None);
        assert_eq!(style.background, Color::TRANSPARENT);
        assert_eq!(style.color, Color::BLACK);
        assert_eq!(style.font_size_px, 16.0);
        assert_eq!(style.font_weight, FontWeight::Normal);
        assert_eq!(style.font_family, None);
    }

    #[test]
    fn should_use_the_v0_tag_default_display_table() {
        assert_eq!(default_display("div"), Display::Block);
        assert_eq!(default_display("p"), Display::Block);
        assert_eq!(default_display("body"), Display::Block);
        assert_eq!(default_display("h1"), Display::Block);
        assert_eq!(default_display("li"), Display::Block);
        assert_eq!(default_display("ul"), Display::Block);
        assert_eq!(default_display("span"), Display::Inline);
        assert_eq!(default_display("a"), Display::Inline);
        assert_eq!(default_display("em"), Display::Inline);
        assert_eq!(default_display("strong"), Display::Inline);
        assert_eq!(default_display("label"), Display::Inline);
        assert_eq!(default_display("input"), Display::Inline);
        assert_eq!(default_display("br"), Display::Inline);
        assert_eq!(default_display("custom-tag"), Display::Inline);
    }

    #[test]
    fn should_use_the_table_tag_defaults_for_table_roles() {
        // Leg 43 (D51): the table tags carry their CSS display roles as
        // tag defaults (the UA display table's v0 subset); `colgroup`/`col`
        // stay plain blocks (empty boxes in v0).
        assert_eq!(default_display("table"), Display::Table);
        assert_eq!(default_display("thead"), Display::TableRowGroup);
        assert_eq!(default_display("tbody"), Display::TableRowGroup);
        assert_eq!(default_display("tfoot"), Display::TableRowGroup);
        assert_eq!(default_display("tr"), Display::TableRow);
        assert_eq!(default_display("td"), Display::TableCell);
        assert_eq!(default_display("th"), Display::TableCell);
        assert_eq!(default_display("caption"), Display::TableCaption);
        assert_eq!(default_display("colgroup"), Display::Block);
        assert_eq!(default_display("col"), Display::Block);
    }

    #[test]
    fn should_apply_box_model_shorthands() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("margin", "20px", &parent);
        assert_eq!(style.margin, Sides::all(Length::Px(20.0)));
        style.apply("padding", "10px", &parent);
        assert_eq!(style.padding, Sides::all(Length::Px(10.0)));
        style.apply("margin", "1px 2px", &parent);
        assert_eq!(
            style.margin,
            Sides {
                top: Length::Px(1.0),
                right: Length::Px(2.0),
                bottom: Length::Px(1.0),
                left: Length::Px(2.0),
            },
            "a later shorthand replaces the whole side set"
        );
    }

    #[test]
    fn should_apply_box_model_longhands() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("margin-top", "5px", &parent);
        style.apply("margin-left", "6px", &parent);
        assert_eq!(style.margin.top, Length::Px(5.0));
        assert_eq!(style.margin.left, Length::Px(6.0));
        assert_eq!(style.margin.right, Length::Px(0.0));
        style.apply("padding-bottom", "7px", &parent);
        assert_eq!(style.padding.bottom, Length::Px(7.0));
    }

    #[test]
    fn should_apply_width_and_height() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("width", "200px", &parent);
        assert_eq!(style.width, Length::Px(200.0));
        style.apply("width", "50%", &parent);
        assert_eq!(style.width, Length::Percent(50.0));
        style.apply("width", "auto", &parent);
        assert_eq!(style.width, Length::Auto);
        style.apply("height", "30px", &parent);
        assert_eq!(style.height, Length::Px(30.0));
    }

    #[test]
    fn should_apply_display_keywords_and_ignore_unknown_ones() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        for (keyword, expected) in [
            ("block", Display::Block),
            ("inline", Display::Inline),
            ("none", Display::None),
            ("flex", Display::Flex),
            ("grid", Display::Grid),
            ("table", Display::Table),
            ("table-row-group", Display::TableRowGroup),
            ("table-row", Display::TableRow),
            ("table-cell", Display::TableCell),
            ("table-caption", Display::TableCaption),
        ] {
            style.apply("display", keyword, &parent);
            assert_eq!(style.display, expected, "display: {keyword}");
        }
        style.apply("display", "contents", &parent);
        assert_eq!(
            style.display,
            Display::TableCaption,
            "unknown keyword ignored"
        );
    }

    #[test]
    fn should_apply_border_shorthand() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("border", "2px solid #333", &parent);
        assert_eq!(style.border_width, Sides::all(Length::Px(2.0)));
        assert_eq!(style.border_style, BorderStyle::Solid);
        assert_eq!(
            style.border_color,
            Color::new(0x33, 0x33, 0x33, 255),
            "styles.html's border"
        );
    }

    #[test]
    fn should_apply_background_and_color() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("background", "#eef", &parent);
        assert_eq!(
            style.background,
            Color::new(0xee, 0xee, 0xff, 255),
            "styles.html's background"
        );
        style.apply("color", "#a00", &parent);
        assert_eq!(style.color, Color::new(0xaa, 0x00, 0x00, 255));
        style.apply("background", "linear-gradient(red, blue)", &parent);
        assert_eq!(
            style.background,
            Color::new(0xee, 0xee, 0xff, 255),
            "unsupported background value keeps the previous one (drops)"
        );
    }

    #[test]
    fn should_apply_font_size_px_and_percent_of_parent() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle {
            font_size_px: 20.0,
            ..BoxStyle::default()
        };
        style.apply("font-size", "24px", &parent);
        assert_eq!(style.font_size_px, 24.0);
        style.apply("font-size", "50%", &parent);
        assert_eq!(style.font_size_px, 10.0, "percent of the parent's size");
        style.apply("font-size", "auto", &parent);
        assert_eq!(style.font_size_px, 10.0, "auto is not a font-size");
    }

    #[test]
    fn should_apply_font_weight_keywords_and_ignore_unknowns() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("font-weight", "bold", &parent);
        assert_eq!(style.font_weight, FontWeight::Bold);
        style.apply("font-weight", "normal", &parent);
        assert_eq!(style.font_weight, FontWeight::Normal);
        style.apply("font-weight", "bolder", &parent);
        assert_eq!(style.font_weight, FontWeight::Normal, "v0: keywords only");
    }

    #[test]
    fn should_store_font_family_raw() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("font-family", "  sans-serif ", &parent);
        assert_eq!(style.font_family.as_deref(), Some("sans-serif"));
        style.apply("font-family", "", &parent);
        assert_eq!(
            style.font_family.as_deref(),
            Some("sans-serif"),
            "empty family is an invalid declaration: it drops, keeping the previous value"
        );
    }

    #[test]
    fn should_apply_the_flex_shorthand_v0_subset() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("flex", "1", &parent);
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_basis, Length::Px(0.0));
        style.apply("flex", "auto", &parent);
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_basis, Length::Auto);
        style.apply("flex", "none", &parent);
        assert_eq!(style.flex_grow, 0.0);
        assert_eq!(style.flex_basis, Length::Auto);
        style.apply("flex", "120px", &parent);
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_basis, Length::Px(120.0));
        style.apply("flex", "25%", &parent);
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_basis, Length::Percent(25.0));
    }

    #[test]
    fn should_apply_gap_lengths() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        style.apply("gap", "8px", &parent);
        assert_eq!(style.gap, Length::Px(8.0));
        style.apply("gap", "normal", &parent);
        assert_eq!(style.gap, Length::Px(0.0));
        style.apply("gap", "garbage", &parent);
        assert_eq!(style.gap, Length::Px(0.0), "an invalid gap drops");
    }

    #[test]
    fn should_apply_grid_template_columns() {
        // Leg 45 (D53): the grid column-track list.
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        assert!(
            style.grid_template_columns.is_empty(),
            "the initial value is an empty track list"
        );
        style.apply("grid-template-columns", "100px 1fr auto", &parent);
        assert_eq!(
            style.grid_template_columns,
            vec![Track::Px(100.0), Track::Fr(1.0), Track::Auto]
        );
        style.apply("grid-template-columns", "repeat(2, 50%)", &parent);
        assert_eq!(
            style.grid_template_columns,
            vec![Track::Percent(50.0), Track::Percent(50.0)]
        );
        style.apply("grid-template-columns", "garbage", &parent);
        assert_eq!(
            style.grid_template_columns,
            vec![Track::Percent(50.0), Track::Percent(50.0)],
            "an invalid track list drops (the prior value stays)"
        );
    }

    #[test]
    fn should_ignore_unknown_properties() {
        let mut style = BoxStyle::default();
        let parent = BoxStyle::default();
        // `position` became a known property at leg 46 (D54); these are
        // still unknown to v0.
        style.apply("z-index", "10", &parent);
        style.apply("text-align", "center", &parent);
        assert_eq!(
            style,
            BoxStyle::default(),
            "v0 applies only known properties"
        );
    }

    #[test]
    fn should_resolve_cascade_over_tag_defaults() {
        let sheet = rowser_css::parse("p { color: red; margin: 1px } .x { color: blue }");
        let element = element("p", Some("x"));
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.display, Display::Block, "tag default survives");
        assert_eq!(
            style.color,
            Color::new(0, 0, 255, 255),
            "class specificity beats type"
        );
        assert_eq!(style.margin, Sides::all(Length::Px(1.0)));
    }

    #[test]
    fn should_inherit_v0_inherited_properties_from_parent() {
        let sheet = rowser_css::parse("p { margin: 1px }");
        let element = element("p", None);
        let ancestors: Vec<&Element> = Vec::new();
        let parent = BoxStyle {
            color: Color::new(1, 2, 3, 255),
            font_size_px: 24.0,
            font_weight: FontWeight::Bold,
            font_family: Some("serif".to_owned()),
            ..BoxStyle::default()
        };
        let style = compute_style(&element, &ancestors, &sheet, &parent);
        assert_eq!(style.color, parent.color);
        assert_eq!(style.font_size_px, 24.0);
        assert_eq!(style.font_weight, FontWeight::Bold);
        assert_eq!(style.font_family.as_deref(), Some("serif"));
        assert_eq!(
            style.margin,
            Sides::all(Length::Px(1.0)),
            "declared margin still applies"
        );
    }

    #[test]
    fn should_apply_position_keywords_and_ignore_unknown_ones() {
        let parent = BoxStyle::default();
        let mut style = BoxStyle::default();
        style.apply("position", "static", &parent);
        assert_eq!(style.position, Position::Static);
        style.apply("position", "relative", &parent);
        assert_eq!(style.position, Position::Relative);
        style.apply("position", "absolute", &parent);
        assert_eq!(style.position, Position::Absolute);
        style.apply("position", "fixed", &parent);
        assert_eq!(style.position, Position::Fixed);
        // Unknown keywords drop leniently (the v0 recovery posture).
        style.apply("position", "sticky", &parent);
        assert_eq!(style.position, Position::Fixed);
    }

    #[test]
    fn should_apply_offset_lengths() {
        let parent = BoxStyle::default();
        let mut style = BoxStyle::default();
        assert_eq!(
            style.offsets,
            Sides::all(Length::Auto),
            "offsets start at auto"
        );
        style.apply("top", "10px", &parent);
        assert_eq!(style.offsets.top, Length::Px(10.0));
        style.apply("right", "50%", &parent);
        assert_eq!(style.offsets.right, Length::Percent(50.0));
        style.apply("bottom", "auto", &parent);
        assert_eq!(style.offsets.bottom, Length::Auto);
        // Garbage drops leniently; the prior value survives.
        style.apply("left", "garbage", &parent);
        assert_eq!(style.offsets.left, Length::Auto);
    }

    #[test]
    fn should_not_inherit_position_or_offsets() {
        // A positioned parent does not leak `position`/offsets into its
        // children (they are not v0 inherited properties).
        let sheet = rowser_css::parse("p { color: red }");
        let element = element("p", None);
        let ancestors: Vec<&Element> = Vec::new();
        let parent = BoxStyle {
            position: Position::Absolute,
            offsets: Sides {
                top: Length::Px(9.0),
                ..Sides::all(Length::Auto)
            },
            ..BoxStyle::default()
        };
        let style = compute_style(&element, &ancestors, &sheet, &parent);
        assert_eq!(style.position, Position::Static);
        assert_eq!(style.offsets, Sides::all(Length::Auto));
    }

    #[test]
    fn should_let_declarations_beat_inherited_values() {
        let sheet = rowser_css::parse("p { color: red }");
        let element = element("p", None);
        let ancestors: Vec<&Element> = Vec::new();
        let parent = BoxStyle {
            color: Color::BLACK,
            ..BoxStyle::default()
        };
        let style = compute_style(&element, &ancestors, &sheet, &parent);
        assert_eq!(style.color, Color::new(255, 0, 0, 255));
    }

    // --- The inline `style` attribute (leg 80, D88) --------------------------

    /// An element carrying a `style` attribute (the parser lowercases the
    /// name; hand-built elements use the lowercase form).
    fn element_with_style(name: &str, style: &str) -> Element {
        Element {
            name: name.to_owned(),
            id: 0,
            attributes: vec![rowser_dom::Attribute {
                name: "style".to_owned(),
                value: style.to_owned(),
            }],
            children: vec![],
        }
    }

    #[test]
    fn should_apply_an_inline_style_attribute_with_an_empty_sheet() {
        let sheet = rowser_css::parse("");
        let element = element_with_style("p", "color: red; margin: 2px");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(255, 0, 0, 255));
        assert_eq!(style.margin, Sides::all(Length::Px(2.0)));
    }

    #[test]
    fn should_let_an_inline_style_beat_a_sheet_rule() {
        let sheet = rowser_css::parse("p { color: blue }");
        let element = element_with_style("p", "color: red");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(255, 0, 0, 255));
    }

    #[test]
    fn should_let_a_sheet_important_rule_beat_an_inline_style() {
        let sheet = rowser_css::parse("p { color: blue !important }");
        let element = element_with_style("p", "color: red");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(0, 0, 255, 255));
    }

    #[test]
    fn should_let_an_inline_important_style_beat_a_sheet_important_rule() {
        let sheet = rowser_css::parse("p { color: blue !important }");
        let element = element_with_style("p", "color: red !important");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(255, 0, 0, 255));
    }

    #[test]
    fn should_drop_invalid_inline_declarations_leniently() {
        let sheet = rowser_css::parse("");
        let element = element_with_style("p", "garbage; color: red");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(255, 0, 0, 255));
    }

    #[test]
    fn should_keep_sheet_only_resolution_without_a_style_attribute() {
        let sheet = rowser_css::parse("p { color: blue }");
        let element = element("p", None);
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.color, Color::new(0, 0, 255, 255));
    }

    /// Builds an element with the given attributes (the D177 media-default
    /// pins need attribute carriers the `class`-only helper lacks).
    fn element_with_attrs(name: &str, attrs: &[(&str, &str)]) -> Element {
        Element {
            name: name.to_owned(),
            id: 0,
            attributes: attrs
                .iter()
                .map(|(name, value)| rowser_dom::Attribute {
                    name: (*name).to_owned(),
                    value: (*value).to_owned(),
                })
                .collect(),
            children: vec![],
        }
    }

    #[test]
    fn should_give_a_video_element_a_block_display_and_its_default_size() {
        // The D177 media shape: `<video>` defaults to a block box at the
        // HTML spec's default video presentation size (300x150).
        let sheet = rowser_css::parse("");
        let element = element_with_attrs("video", &[]);
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.display, Display::Block, "`<video>` rides a block box");
        assert_eq!(style.width, Length::Px(300.0), "the default video width");
        assert_eq!(style.height, Length::Px(150.0), "the default video height");
    }

    #[test]
    fn should_hide_an_audio_element_without_controls() {
        // The HTML/UA shape: `<audio>` without `controls` is not rendered.
        let sheet = rowser_css::parse("");
        let element = element_with_attrs("audio", &[]);
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(
            style.display,
            Display::None,
            "a controls-less `<audio>` hides"
        );
    }

    #[test]
    fn should_give_an_audio_element_with_controls_its_bar_size() {
        // `<audio controls>` renders as its controls-bar box (the v0 bar
        // height — the design value rides the constant).
        let sheet = rowser_css::parse("");
        let element = element_with_attrs("audio", &[("controls", "")]);
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(
            style.display,
            Display::Block,
            "`<audio controls>` rides a block box"
        );
        assert_eq!(style.width, Length::Px(300.0), "the audio bar width");
        assert_eq!(style.height, Length::Px(28.0), "the audio bar height");
    }

    #[test]
    fn should_ride_the_width_and_height_attributes_as_presentational_hints() {
        // The HTML shape: the width/height attributes are presentational
        // hints (integer px) between the defaults and the author cascade.
        let sheet = rowser_css::parse("");
        let element = element_with_attrs("video", &[("width", "640"), ("height", "360")]);
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(style.width, Length::Px(640.0), "the width attribute rides");
        assert_eq!(
            style.height,
            Length::Px(360.0),
            "the height attribute rides"
        );
        // A non-integer attribute value falls through to the default.
        let element = element_with_attrs("video", &[("width", "abc")]);
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(
            style.width,
            Length::Px(300.0),
            "an unparsable width rides the default"
        );
    }

    #[test]
    fn should_let_author_declarations_override_the_media_defaults() {
        // The cascade shape: author declarations (the inline tier rides
        // highest) outrank the media tag defaults + the attribute hints.
        let sheet = rowser_css::parse("");
        let element = element_with_style("video", "width: 100px; display: inline");
        let ancestors: Vec<&Element> = Vec::new();
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(
            style.width,
            Length::Px(100.0),
            "the declaration overrides the hint"
        );
        assert_eq!(
            style.display,
            Display::Inline,
            "the declaration overrides the tag-default display"
        );
        // The attribute hint rides between the default and the declaration.
        let element = element_with_attrs("video", &[("width", "640"), ("style", "width: 100px")]);
        let style = compute_style(&element, &ancestors, &sheet, &BoxStyle::default());
        assert_eq!(
            style.width,
            Length::Px(100.0),
            "the declaration outranks the attribute"
        );
    }
}
