//! Block layout engine: the box tree ([`crate::box_tree`]) becomes
//! positioned geometry with inline text flowed through [`rowser_text`]
//! (leg 15, D34).
//!
//! v0 model (D34): static positioning only (no floats, no `position`, no
//! fragmentation); block-in-block flow with the CSS box model (`width` is
//! the content width; padding and border stack outside it; margins outside
//! those); `width: auto` fills the containing block minus margins; auto
//! height fits content (children's margin boxes stack — **no margin
//! collapsing**, a recorded refinement); percentages resolve against the
//! containing block's width (`height` percentages behave as `auto`). Inline
//! content flows through [`rowser_text::layout_lines`] (D31) at the box's
//! font size into line boxes stacked by the font's line height; `<br>`
//! segments become blank lines. Zero/negative content widths and font sizes
//! skip text layout (the guards [`layout_lines`] would reject).
//!
//! All geometry is float px, screen y-down; [`LaidLine::baseline_y`] is
//! absolute, and [`LaidChild::Inline`]'s glyph x positions are relative to
//! its `left` edge (the containing box's content left), so display-list
//! glue can blit without re-deriving anything.

use std::fmt;

use rowser_css::Stylesheet;
use rowser_dom::Document;
use rowser_text::{LineBox, TextDirection, font_metrics, layout_lines};

use crate::box_tree::{BoxChild, LayoutBox, build};
use crate::style::BoxStyle;
use crate::values::{BorderStyle, Length, Side};

/// The font bytes and face the inline flow shapes with (the app picks a
/// face via [`rowser_text::FontSystem`]; tests use the committed fixture
/// font, D28's hermetic policy).
#[derive(Clone, Copy, Debug)]
pub struct TextContext<'a> {
    /// The font file bytes.
    pub font_data: &'a [u8],
    /// The face index within `font_data`.
    pub face_index: u32,
}

/// Errors from [`layout`]: only the text seam can fail (bad font data);
/// layout itself is total (invalid dimensions degrade to zero-size boxes).
#[derive(Debug)]
pub enum LayoutError {
    /// The text shaping/metrics seam rejected the font data or face.
    Text(rowser_text::LayoutError),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(err) => write!(f, "layout failed: {err}"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// A float rectangle in px, screen y-down (the layout-stage counterpart of
/// `rowser_render::Rect`, which is integer for the paint model, D23).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    /// The left edge's x.
    pub x: f32,
    /// The top edge's y.
    pub y: f32,
    /// The width in px.
    pub width: f32,
    /// The height in px.
    pub height: f32,
}

/// One laid-out text line: its absolute baseline plus the line box from
/// [`rowser_text`] (glyph `x_px` values are relative to the group's
/// [`LaidChild::Inline`] `left` edge).
#[derive(Clone, Debug, PartialEq)]
pub struct LaidLine {
    /// The baseline's absolute y (screen y-down); blit y = baseline + the
    /// D29 raster offset.
    pub baseline_y: f32,
    /// The line box (glyphs in logical order, D31).
    pub line: LineBox,
}

/// One content slot of a [`LaidBox`], mirroring [`BoxChild`] with geometry
/// attached.
#[derive(Clone, Debug, PartialEq)]
pub enum LaidChild {
    /// A nested laid-out block box.
    Block(LaidBox),
    /// A group of inline content: its left edge (the containing box's
    /// content left) plus its line boxes, in order.
    Inline {
        /// The content-box left edge the glyphs' `x_px` are relative to.
        left: f32,
        /// The group's line boxes (blank `<br>` lines included), in order.
        lines: Vec<LaidLine>,
    },
}

/// A laid-out box: computed style plus absolute border-box geometry plus
/// its laid-out content.
#[derive(Clone, Debug, PartialEq)]
pub struct LaidBox {
    /// The box's computed style (as resolved by [`crate::style`]).
    pub style: BoxStyle,
    /// The border box's absolute position and size.
    pub border_box: RectF,
    /// The box's content, in source order.
    pub children: Vec<LaidChild>,
}

/// The result of [`layout`]: the root box plus the document's total height.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutResult {
    /// The root (body) box with absolute geometry.
    pub root: LaidBox,
    /// The document height in px: the root's margin-box bottom (root y +
    /// resolved margin-box height).
    pub height_px: f32,
}

/// Lays out `document` under `sheet` at `viewport_width` px: box tree
/// construction ([`crate::box_tree`]) followed by block layout with inline
/// text flow ([`crate::layout`]). The only failure mode is the text seam
/// rejecting the font (D34).
#[must_use = "the laid-out tree is the point of the call"]
pub fn layout(
    document: &Document,
    sheet: &Stylesheet,
    viewport_width: f32,
    text: &TextContext<'_>,
) -> Result<LayoutResult, LayoutError> {
    let tree = build(document, sheet);
    let text = TextLayout::new(text)?;
    let viewport = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        0.0
    };
    let (root, margin_box_height) = layout_box(&tree, Containing::new(viewport, 0.0), 0.0, &text)?;
    Ok(LayoutResult {
        height_px: root.border_box.y + margin_box_height,
        root,
    })
}

/// The containing block a box lays out against: its content-box width and
/// content-box left edge (px, screen y-down; y is supplied per call).
#[derive(Clone, Copy, Debug)]
struct Containing {
    width: f32,
    x: f32,
}

impl Containing {
    const fn new(width: f32, x: f32) -> Self {
        Self { width, x }
    }
}

/// Precomputed font-seam constants: the ascent and line-height factors per
/// em (px = factor × font-size, D30/D31 conversions).
struct TextLayout<'a> {
    font_data: &'a [u8],
    face_index: u32,
    /// Ascent above the baseline per em.
    ascent_per_em: f32,
    /// Line height (`ascent - descent + line_gap`) per em.
    line_height_per_em: f32,
}

impl<'a> TextLayout<'a> {
    fn new(text: &TextContext<'a>) -> Result<Self, LayoutError> {
        let metrics = font_metrics(text.font_data, text.face_index)
            .map_err(|err| LayoutError::Text(err.into()))?;
        Ok(Self {
            font_data: text.font_data,
            face_index: text.face_index,
            ascent_per_em: metrics.ascent / metrics.units_per_em,
            line_height_per_em: metrics.height() / metrics.units_per_em,
        })
    }
}

/// Lays out one box at `y_cursor` (where its margin-top starts) inside
/// `containing`; returns the laid box plus its resolved margin-box height
/// (the cursor advance for the parent, D34: no margin collapsing).
fn layout_box(
    b: &LayoutBox,
    containing: Containing,
    y_cursor: f32,
    text: &TextLayout<'_>,
) -> Result<(LaidBox, f32), LayoutError> {
    let style = &b.style;
    // Margins may be negative (CSS); padding and border clamp to ≥ 0.
    let margin_left = style.margin.resolve(Side::Left, containing.width);
    let margin_right = style.margin.resolve(Side::Right, containing.width);
    let margin_top = style.margin.resolve(Side::Top, containing.width);
    let margin_bottom = style.margin.resolve(Side::Bottom, containing.width);

    let padding_left = style.padding.resolve(Side::Left, containing.width).max(0.0);
    let padding_right = style
        .padding
        .resolve(Side::Right, containing.width)
        .max(0.0);
    let padding_top = style.padding.resolve(Side::Top, containing.width).max(0.0);
    let padding_bottom = style
        .padding
        .resolve(Side::Bottom, containing.width)
        .max(0.0);
    // Borders paint only when the style is solid; otherwise they occupy
    // nothing (D34).
    let (border_left, border_right, border_top, border_bottom) =
        if style.border_style == BorderStyle::Solid {
            (
                style
                    .border_width
                    .resolve(Side::Left, containing.width)
                    .max(0.0),
                style
                    .border_width
                    .resolve(Side::Right, containing.width)
                    .max(0.0),
                style
                    .border_width
                    .resolve(Side::Top, containing.width)
                    .max(0.0),
                style
                    .border_width
                    .resolve(Side::Bottom, containing.width)
                    .max(0.0),
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };

    // Content width: fixed, percentage of the containing block (content-box
    // sizing: percentages do not subtract padding), or auto — which fills
    // the containing block *minus* margins, padding, and borders, so the
    // border box spans the available width (CSS 2.1 §10.3.3). Rust's
    // f32::max ignores NaN, so degenerate inputs settle at 0.
    let content_width = match style.width {
        Length::Px(value) => value.max(0.0),
        Length::Percent(percent) => (percent / 100.0 * containing.width).max(0.0),
        Length::Auto => (containing.width
            - margin_left
            - margin_right
            - padding_left
            - padding_right
            - border_left
            - border_right)
            .max(0.0),
    };

    let border_box_x = containing.x + margin_left;
    let border_box_y = y_cursor + margin_top;
    let border_box_width =
        content_width + padding_left + padding_right + border_left + border_right;
    // Content top: inside border and padding; the inline/block cursor
    // advances through it (absolute y).
    let mut cursor = border_box_y + border_top + padding_top;
    let content_x = border_box_x + border_left + padding_left;

    let child_containing = Containing::new(content_width, content_x);
    let text_fits = style.font_size_px.is_finite() && style.font_size_px > 0.0;
    let width_fits = content_width.is_finite() && content_width > 0.0;
    let mut children = Vec::with_capacity(b.children.len());
    for child in &b.children {
        match child {
            BoxChild::Inline(segments) => {
                let mut lines = Vec::new();
                for segment in segments {
                    if segment.is_empty() {
                        // A `<br>`-closed empty segment: one blank line at
                        // the block's font metrics (D34).
                        lines.push(LaidLine {
                            baseline_y: cursor + text.ascent_per_em * style.font_size_px,
                            line: LineBox {
                                glyphs: Vec::new(),
                                width_px: 0.0,
                            },
                        });
                        cursor += text.line_height_per_em * style.font_size_px;
                    } else if text_fits && width_fits {
                        let paragraph = layout_lines(
                            text.font_data,
                            text.face_index,
                            segment,
                            TextDirection::LeftToRight,
                            style.font_size_px,
                            content_width,
                        )
                        .map_err(LayoutError::Text)?;
                        for line in paragraph.lines {
                            lines.push(LaidLine {
                                baseline_y: cursor + text.ascent_per_em * style.font_size_px,
                                line,
                            });
                            cursor += paragraph.line_height_px;
                        }
                    }
                    // Otherwise (zero width or font size): the segment
                    // contributes no lines — the v0 guard (D34).
                }
                children.push(LaidChild::Inline {
                    left: content_x,
                    lines,
                });
            }
            BoxChild::Block(child_box) => {
                let (laid, margin_box_height) =
                    layout_box(child_box, child_containing, cursor, text)?;
                cursor += margin_box_height;
                children.push(LaidChild::Block(laid));
            }
        }
    }

    // Auto height fits the consumed content; fixed px heights win (v0:
    // overflow is ignored); percentage heights behave as auto (D34).
    let content_top = border_box_y + border_top + padding_top;
    let content_height = match style.height {
        Length::Px(value) if value.is_finite() && value > 0.0 => value,
        _ => (cursor - content_top).max(0.0),
    };
    let border_box_height =
        padding_top + content_height + padding_bottom + border_top + border_bottom;

    let laid = LaidBox {
        style: style.clone(),
        border_box: RectF {
            x: border_box_x,
            y: border_box_y,
            width: border_box_width,
            height: border_box_height,
        },
        children,
    };
    Ok((laid, margin_top + border_box_height + margin_bottom))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed deterministic fixture font (D28 test-font policy):
    /// compile-time embed keeps layout tests hermetic.
    const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

    fn ctx() -> TextContext<'static> {
        TextContext {
            font_data: FONT,
            face_index: 0,
        }
    }

    fn layout_html(html: &str, viewport_width: f32) -> Result<LayoutResult, LayoutError> {
        let document = rowser_dom::parse(html);
        let sheet = rowser_css::stylesheet_from_document(&document);
        layout(&document, &sheet, viewport_width, &ctx())
    }

    /// The fixture font's line height at `size_px` (D30/D31 conversion).
    fn line_height(size_px: f32) -> f32 {
        let metrics = font_metrics(FONT, 0).unwrap();
        (metrics.height() + metrics.line_gap) * size_px / metrics.units_per_em
    }

    /// The fixture font's ascent in px at `size_px`.
    fn ascent(size_px: f32) -> f32 {
        let metrics = font_metrics(FONT, 0).unwrap();
        metrics.ascent * size_px / metrics.units_per_em
    }

    #[test]
    fn should_lay_out_an_empty_body_at_the_viewport() {
        let result = layout_html("<body></body>", 640.0).unwrap();
        assert_eq!(result.root.border_box.x, 0.0);
        assert_eq!(result.root.border_box.y, 0.0);
        assert_eq!(result.root.border_box.width, 640.0, "auto width fills");
        assert_eq!(result.root.border_box.height, 0.0);
        assert!(result.root.children.is_empty());
        assert_eq!(result.height_px, 0.0);
    }

    #[test]
    fn should_place_fixed_width_and_margin_boxes() {
        let result = layout_html(
            "<body><style>div { width: 200px; margin: 20px }</style><div>ABC</div></body>",
            640.0,
        )
        .unwrap();
        let div = match &result.root.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected a block child, found {other:?}"),
        };
        assert_eq!(div.border_box.x, 20.0, "margin-left offsets the border box");
        assert_eq!(div.border_box.y, 20.0, "margin-top offsets the border box");
        assert_eq!(div.border_box.width, 200.0, "width is the content width");
        assert_eq!(div.border_box.height, line_height(16.0), "one text line");
    }

    #[test]
    fn should_stack_padding_and_border_outside_the_content() {
        let result = layout_html(
            "<body><style>div { width: 100px; padding: 10px; border: 2px solid }</style>\
             <div>ABC</div></body>",
            640.0,
        )
        .unwrap();
        let div = &result.root.children[0];
        let LaidChild::Block(div) = div else {
            panic!("expected a block child");
        };
        assert_eq!(
            div.border_box.width,
            100.0 + 20.0 + 4.0,
            "content + padding + border"
        );
        assert_eq!(div.border_box.height, 20.0 + 4.0 + line_height(16.0));
        let LaidChild::Inline { left, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(*left, 12.0, "content left = border box + border + padding");
    }

    #[test]
    fn should_stack_block_children_by_margin_boxes() {
        let result = layout_html(
            "<body><style>.a { margin-bottom: 5px } .b { margin-top: 10px }</style>\
             <div class=\"a\">A</div><div class=\"b\">B</div></body>",
            640.0,
        )
        .unwrap();
        let first = &result.root.children[0];
        let second = &result.root.children[1];
        let (LaidChild::Block(first), LaidChild::Block(second)) = (first, second) else {
            panic!("expected two block children");
        };
        let expected_y = first.border_box.y
            + first.border_box.height
            + 5.0 // first's margin-bottom (no collapsing, D34)
            + 10.0; // second's margin-top
        assert_eq!(second.border_box.y, expected_y);
    }

    #[test]
    fn should_flow_inline_text_into_line_boxes() {
        let result = layout_html("<body><div>ABC</div></body>", 640.0).unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let LaidChild::Inline { left, lines } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(*left, 0.0);
        assert_eq!(lines.len(), 1, "ABC fits on one line");
        let line = &lines[0];
        assert_eq!(
            line.baseline_y,
            ascent(16.0),
            "baseline = content top + ascent"
        );
        assert!(!line.line.glyphs.is_empty());
        assert!(line.line.width_px > 0.0);
    }

    #[test]
    fn should_wrap_text_to_the_content_width() {
        // 1 px forces every word onto its own line (layout_lines' forced
        // first word, D31).
        let result = layout_html(
            "<body><style>div { width: 1px }</style><div>ABC ABC ABC</div></body>",
            640.0,
        )
        .unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let LaidChild::Inline { lines, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(lines.len(), 3, "one line per forced word");
        // Lines stack by the line height (f32 accumulation tolerance: the
        // baseline difference sums float additions, D30 pen policy).
        let diff = lines[1].baseline_y - lines[0].baseline_y;
        assert!(
            (diff - line_height(16.0)).abs() < 1e-4,
            "line stacking: {diff} vs {}",
            line_height(16.0)
        );
    }

    #[test]
    fn should_render_br_segments_as_lines_and_blank_lines() {
        let result = layout_html("<body><div>A<br>B</div></body>", 640.0).unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let LaidChild::Inline { lines, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(lines.len(), 2);

        let result = layout_html("<body><div>A<br><br>B</div></body>", 640.0).unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let LaidChild::Inline { lines, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(lines.len(), 3, "the doubled break is a blank line");
        assert!(
            lines[1].line.glyphs.is_empty(),
            "the blank line has no glyphs"
        );
        assert_eq!(lines[1].line.width_px, 0.0);
    }

    #[test]
    fn should_fill_auto_width_spanning_padding_and_border() {
        // CSS 2.1 §10.3.3: `width: auto` fills the containing block minus
        // margins, padding, and borders — the border box spans the width.
        let result = layout_html(
            "<body><style>div { padding: 10px; border: 2px solid }</style>\
             <div>ABC</div></body>",
            640.0,
        )
        .unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        assert_eq!(
            div.border_box.width, 640.0,
            "the border box fills the viewport"
        );
        let LaidChild::Inline { left, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert_eq!(*left, 12.0, "content left = border (2) + padding (10)");
    }

    #[test]
    fn should_resolve_percent_width_against_the_containing_block() {
        let result = layout_html(
            "<body><style>div { width: 50% }</style><div>ABC</div></body>",
            640.0,
        )
        .unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        assert_eq!(div.border_box.width, 320.0);
    }

    #[test]
    fn should_treat_percent_height_as_auto() {
        let result = layout_html(
            "<body><style>div { height: 50% }</style><div>ABC</div></body>",
            640.0,
        )
        .unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        assert_eq!(
            div.border_box.height,
            line_height(16.0),
            "auto height fits content"
        );
    }

    #[test]
    fn should_clip_fixed_height_and_ignore_overflow() {
        let result = layout_html(
            "<body><style>div { height: 10px }</style><div>ABC ABC ABC ABC</div></body>",
            640.0,
        )
        .unwrap();
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        assert_eq!(
            div.border_box.height, 10.0,
            "fixed height wins (v0: no overflow handling)"
        );
    }

    #[test]
    fn should_skip_text_when_the_content_width_is_zero() {
        let result = layout_html("<body><div>ABC</div></body>", 0.0).unwrap();
        assert_eq!(result.root.border_box.width, 0.0);
        let LaidChild::Block(div) = &result.root.children[0] else {
            panic!("expected a block child");
        };
        let LaidChild::Inline { lines, .. } = &div.children[0] else {
            panic!("expected inline content");
        };
        assert!(lines.is_empty(), "zero width fits nothing (v0 guard, D34)");
    }

    #[test]
    fn should_error_when_the_font_seam_rejects_the_data() {
        let document = rowser_dom::parse("<body><div>ABC</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let bad = TextContext {
            font_data: &[],
            face_index: 0,
        };
        let err = layout(&document, &sheet, 640.0, &bad).unwrap_err();
        assert!(matches!(err, LayoutError::Text(_)), "got {err:?}");
    }
}
