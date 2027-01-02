//! Block layout engine: the box tree ([`crate::box_tree`]) becomes
//! positioned geometry with inline text flowed through [`rowser_text`]
//! (leg 15, D34).
//!
//! v0 model (D34): block-in-block flow with the CSS box model (`width` is
//! the content width; padding and border stack outside it; margins outside
//! those); `width: auto` fills the containing block minus margins; auto
//! height fits content (children's margin boxes stack — **no margin
//! collapsing**, a recorded refinement); percentages resolve against the
//! containing block's width (`height` percentages behave as `auto`).
//! Positioning landed at leg 46 (D54): `position: relative` shifts a box
//! by its `top`/`right`/`bottom`/`left` offsets without touching the
//! cursor; `absolute`/`fixed` leave the flow for their containing block
//! (the nearest positioned ancestor's padding box, or the initial
//! containing block). Floats and fragmentation remain recorded gaps.
//! Inline
//! content flows through [`rowser_text::layout_lines`] (D31) at the box's
//! font size into line boxes stacked by the font's line height; `<br>`
//! segments become blank lines. Zero/negative content widths and font sizes
//! skip text layout (the guards [`layout_lines`] would reject).
//!
//! Inline run geometry (D39): each segment's runs are concatenated (the
//! box tree guarantees the concatenation is the segment's normalized text)
//! and shaped at the containing block's font size; shaped glyphs are then
//! attributed back to runs by cluster containment (full-text byte offsets,
//! D31), producing one absolute hit [`RectF`] fragment per run per line it
//! touches (non-whitespace glyphs only). Per-inline *styling* at
//! shaping/paint time (different font sizes/colors per run) is a recorded
//! refinement; v0 shapes each segment at the block's font size (D39).
//!
//! All geometry is float px, screen y-down; [`LaidLine::baseline_y`] is
//! absolute, and [`LaidChild::Inline`]'s glyph x positions are relative to
//! its `left` edge (the containing box's content left), so display-list
//! glue can blit without re-deriving anything.

use std::fmt;

use rowser_css::Stylesheet;
use rowser_dom::Document;
use rowser_text::{LineBox, PlacedGlyph, TextDirection, font_metrics, layout_lines};

use crate::box_tree::{BoxChild, InlineSegment, LayoutBox, MediaBox, RunIdentity, build};
use crate::style::{BoxStyle, Display, Position};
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
// The size difference between the variants comes from `LaidBox`'s growth
// with `BoxStyle` (leg 45's grid track list pushed it past clippy's 200-byte
// `large_enum_variant` threshold); boxing the `Block` variant would be a
// breaking API change for every paint/hit consumer, and this enum is
// transient per-slot layout state — the difference is a few bytes per box.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum LaidChild {
    /// A nested laid-out block box.
    Block(LaidBox),
    /// A group of inline content with per-run hit geometry (D39).
    Inline(LaidInline),
}

/// A laid-out inline group: its left edge plus its `<br>`-delimited
/// segments (D39).
#[derive(Clone, Debug, PartialEq)]
pub struct LaidInline {
    /// The content-box left edge the glyphs' `x_px` are relative to.
    pub left: f32,
    /// The group's segments, in source order.
    pub segments: Vec<LaidSegment>,
}

/// One laid-out `<br>`-delimited segment of inline content (D39).
#[derive(Clone, Debug, PartialEq)]
pub struct LaidSegment {
    /// The segment's line boxes (an empty segment is one blank line), in
    /// order.
    pub lines: Vec<LaidLine>,
    /// The segment's runs with hit geometry, in source order (empty for a
    /// blank segment).
    pub runs: Vec<LaidRun>,
}

/// One laid-out inline run: its text, style, and identity from the box
/// tree plus its hit fragments (D39).
#[derive(Clone, Debug, PartialEq)]
pub struct LaidRun {
    /// The run's normalized text (as grouped by [`crate::box_tree`]).
    pub text: String,
    /// The owning element's computed style.
    pub style: BoxStyle,
    /// The interaction identity (None for bare text).
    pub identity: Option<RunIdentity>,
    /// Hit rectangles, one per line the run touches (absolute px, screen
    /// y-down; the font's content area: ascent above and descent below the
    /// baseline, D39).
    pub fragments: Vec<RectF>,
    /// Whether the run is an intrinsic-marked form control (leg 30, D45):
    /// while the run's text is empty, layout places its box fragment (a
    /// [`INTRINSIC_BOX_WIDTH_EM`]-wide rect at its pen) instead of text
    /// fragments.
    pub intrinsic_box: bool,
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
    /// The media element identity (the D177 media rendering shape — the
    /// [`crate::box_tree::MediaBox`] carry-through): `Some` for a
    /// `<video>`/`<audio>` box, `None` for every other box.
    pub media: Option<MediaBox>,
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
    layout_tree(&tree, viewport_width, text)
}

/// Lays out a kept box tree at `viewport_width` px — the layout half of
/// [`layout`] without the box-tree construction (leg 24: the app re-layouts
/// a tree after editing a control's value text via
/// [`crate::box_tree::set_run_text`], keeping the document/CSS stages out
/// of the edit path).
#[must_use = "the laid-out tree is the point of the call"]
pub fn layout_tree(
    tree: &LayoutBox,
    viewport_width: f32,
    text: &TextContext<'_>,
) -> Result<LayoutResult, LayoutError> {
    let text = TextLayout::new(text)?;
    let viewport = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        0.0
    };
    // The root's positioning context (leg 46, D54): no positioned
    // ancestor — absolute boxes with no positioned ancestor anchor to
    // the initial containing block (the viewport).
    let context = PositionContext {
        anchor: None,
        icb_width: viewport,
    };
    let (root, margin_box_height) =
        layout_box(tree, Containing::new(viewport, 0.0), 0.0, &text, &context)?;
    Ok(LayoutResult {
        height_px: root.border_box.y + margin_box_height,
        root,
    })
}

/// The containing block a box lays out against: its content-box width and
/// content-box left edge (px, screen y-down; y is supplied per call).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Containing {
    pub(crate) width: f32,
    pub(crate) x: f32,
}

impl Containing {
    pub(crate) const fn new(width: f32, x: f32) -> Self {
        Self { width, x }
    }
}

/// Precomputed font-seam constants: the ascent and line-height factors per
/// em (px = factor × font-size, D30/D31 conversions).
pub(crate) struct TextLayout<'a> {
    pub(crate) font_data: &'a [u8],
    pub(crate) face_index: u32,
    /// Font units per em (the advance-conversion denominator, D30).
    pub(crate) units_per_em: f32,
    /// Ascent above the baseline per em.
    pub(crate) ascent_per_em: f32,
    /// Em height (`ascent - descent`) per em: the font's content area
    /// (D39's hit fragments use it).
    pub(crate) em_height_per_em: f32,
    /// Line height (`ascent - descent + line_gap`) per em.
    pub(crate) line_height_per_em: f32,
}

impl<'a> TextLayout<'a> {
    fn new(text: &TextContext<'a>) -> Result<Self, LayoutError> {
        let metrics = font_metrics(text.font_data, text.face_index)
            .map_err(|err| LayoutError::Text(err.into()))?;
        Ok(Self {
            font_data: text.font_data,
            face_index: text.face_index,
            units_per_em: metrics.units_per_em,
            ascent_per_em: metrics.ascent / metrics.units_per_em,
            em_height_per_em: metrics.height() / metrics.units_per_em,
            line_height_per_em: metrics.height() / metrics.units_per_em,
        })
    }
}

/// One box's resolved chrome per side: padding + border (the border
/// occupies nothing unless the style is solid — D34). Percentages resolve
/// against `containing_width` (the v0 percentage basis).
pub(crate) struct Chrome {
    /// The left chrome (border + padding) in px.
    pub(crate) left: f32,
    /// The right chrome in px.
    pub(crate) right: f32,
    /// The top chrome in px.
    pub(crate) top: f32,
    /// The bottom chrome in px.
    pub(crate) bottom: f32,
}

/// The positioned ancestor a box resolves `position: absolute` offsets
/// against (leg 46, D54): its **padding box** (CSS 2.1 §10.1.1). The x/y/
/// width are final when the anchor is created (the ancestor's position
/// and size are known before its children lay out); the height is
/// definite only when the ancestor declares a px height — an auto-height
/// ancestor's height is unknown until its children have laid out, so
/// `bottom`-anchored boxes fall back to their static position (recorded).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PositionAnchor {
    /// The padding box's left edge (px).
    pub(crate) x: f32,
    /// The padding box's top edge (px).
    pub(crate) y: f32,
    /// The padding box's width (px).
    pub(crate) width: f32,
    /// The padding box's height when definite (px).
    pub(crate) height: Option<f32>,
}

/// The positioning context threaded through layout (leg 46, D54): the
/// nearest positioned ancestor's anchor plus the initial containing
/// block's width (the viewport).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PositionContext<'a> {
    /// The nearest positioned (non-static) ancestor's anchor, or `None`
    /// at the root.
    pub(crate) anchor: Option<&'a PositionAnchor>,
    /// The initial containing block's width (the viewport width, px).
    pub(crate) icb_width: f32,
}

/// Whether a box leaves the normal flow (leg 46, D54).
#[must_use]
pub(crate) fn is_out_of_flow(b: &LayoutBox) -> bool {
    matches!(b.style.position, Position::Absolute | Position::Fixed)
}

/// The (x, y) shift a positioned box applies (leg 46, D54): `position:
/// relative` shifts by its offsets — `left`/`top` win when declared,
/// `right`/`bottom` shift negatively, `auto` contributes nothing; every
/// other scheme shifts nothing here (absolute/fixed resolve their
/// position in [`layout_out_of_flow`]). Percentages resolve against
/// `basis` (the v0 width basis — CSS resolves vertical percentages
/// against the containing block's height, which v0 does not track;
/// recorded).
pub(crate) fn relative_shift(style: &BoxStyle, basis: f32) -> (f32, f32) {
    if style.position != Position::Relative {
        return (0.0, 0.0);
    }
    let shift = |primary: Length, secondary: Length| match primary {
        Length::Auto => match secondary {
            Length::Auto => 0.0,
            _ => -secondary.resolve(basis),
        },
        _ => primary.resolve(basis),
    };
    (
        shift(style.offsets.left, style.offsets.right),
        shift(style.offsets.top, style.offsets.bottom),
    )
}

/// Resolves one box's border width per side (leg 46, D54: the padding-box
/// seam the positioning anchor needs — borders alone, not padding +
/// border). Borders occupy nothing unless the style is solid (D34).
pub(crate) fn resolve_border_widths(
    style: &BoxStyle,
    containing_width: f32,
) -> (f32, f32, f32, f32) {
    if style.border_style == BorderStyle::Solid {
        (
            style
                .border_width
                .resolve(Side::Left, containing_width)
                .max(0.0),
            style
                .border_width
                .resolve(Side::Right, containing_width)
                .max(0.0),
            style
                .border_width
                .resolve(Side::Top, containing_width)
                .max(0.0),
            style
                .border_width
                .resolve(Side::Bottom, containing_width)
                .max(0.0),
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    }
}

/// Resolves one box's padding + border per side (leg 43: the shared seam
/// the block path and the table-cell path both size against).
pub(crate) fn resolve_chrome(style: &BoxStyle, containing_width: f32) -> Chrome {
    let pad = |side| style.padding.resolve(side, containing_width).max(0.0);
    // Borders paint only when the style is solid; otherwise they occupy
    // nothing (D34).
    let (border_left, border_right, border_top, border_bottom) =
        resolve_border_widths(style, containing_width);
    Chrome {
        left: pad(Side::Left) + border_left,
        right: pad(Side::Right) + border_right,
        top: pad(Side::Top) + border_top,
        bottom: pad(Side::Bottom) + border_bottom,
    }
}

/// Lays out one box at `y_cursor` (where its margin-top starts) inside
/// `containing`: the generic block path resolves the box's position and
/// content width from its margins and `width` declaration, then delegates
/// to [`layout_box_at`]. Out-of-flow boxes (leg 46, D54) resolve against
/// their containing block instead (the cursor never sees them).
pub(crate) fn layout_box(
    b: &LayoutBox,
    containing: Containing,
    y_cursor: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(LaidBox, f32), LayoutError> {
    let style = &b.style;
    // Out-of-flow boxes (leg 46, D54) leave the normal flow.
    if is_out_of_flow(b) {
        return layout_out_of_flow(b, containing, y_cursor, text, context);
    }
    // Margins may be negative (CSS).
    let margin_left = style.margin.resolve(Side::Left, containing.width);
    let margin_right = style.margin.resolve(Side::Right, containing.width);
    let margin_top = style.margin.resolve(Side::Top, containing.width);

    let chrome = resolve_chrome(style, containing.width);

    // Content width: fixed, percentage of the containing block (content-box
    // sizing: percentages do not subtract padding), or auto — which fills
    // the containing block *minus* margins, chrome, so the border box spans
    // the available width (CSS 2.1 §10.3.3). Rust's f32::max ignores NaN,
    // so degenerate inputs settle at 0.
    let content_width = match style.width {
        Length::Px(value) => value.max(0.0),
        Length::Percent(percent) => (percent / 100.0 * containing.width).max(0.0),
        Length::Auto => {
            (containing.width - margin_left - margin_right - chrome.left - chrome.right).max(0.0)
        }
    };

    // Relative offsets (leg 46, D54) shift the border box — and everything
    // flowing from it — without touching the cursor or the siblings.
    let (shift_x, shift_y) = relative_shift(style, containing.width);
    let border_box_x = containing.x + margin_left + shift_x;
    let border_box_y = y_cursor + margin_top + shift_y;
    layout_box_at(
        b,
        containing,
        border_box_x,
        border_box_y,
        content_width,
        text,
        context,
    )
}

/// Lays out one out-of-flow box (`position: absolute`/`fixed`, leg 46,
/// D54): it leaves the normal flow (the caller never advances the cursor
/// by its height) and resolves against its containing block — the nearest
/// positioned ancestor's padding box, or the initial containing block (the
/// viewport) for `fixed` and for absolute boxes with no positioned
/// ancestor.
///
/// The resolution follows CSS 2.1 §10.3.7 (horizontal) and §10.6.4
/// (vertical), LTR, with the recorded v0 simplifications: shrink-to-fit
/// measures max-content (the D44 seam — no min-content); percentages
/// resolve against the containing block's width (the v0 basis);
/// `bottom`-anchored auto-height boxes fall back to their static position
/// when the ancestor's height is indefinite.
fn layout_out_of_flow(
    b: &LayoutBox,
    containing: Containing,
    y_cursor: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(LaidBox, f32), LayoutError> {
    let style = &b.style;
    // The containing block: fixed (and anchor-less absolute) use the ICB.
    let (cb_x, cb_y, cb_width, cb_height) = match context.anchor {
        Some(anchor) if style.position == Position::Absolute => {
            (anchor.x, anchor.y, anchor.width, anchor.height)
        }
        _ => (0.0, 0.0, context.icb_width, None),
    };
    // The box's own geometry resolves against the containing block's
    // width (the v0 percentage basis).
    let margin_left = style.margin.resolve(Side::Left, cb_width);
    let margin_right = style.margin.resolve(Side::Right, cb_width);
    let margin_top = style.margin.resolve(Side::Top, cb_width);
    let margin_bottom = style.margin.resolve(Side::Bottom, cb_width);
    let chrome = resolve_chrome(style, cb_width);
    let chrome_horizontal = chrome.left + chrome.right;
    let chrome_vertical = chrome.top + chrome.bottom;

    // The static position: where the box would have flowed (the flow
    // parent's cursor and content edge — the CSS static-position rule
    // for auto offsets).
    let static_x = containing.x + style.margin.resolve(Side::Left, containing.width);
    let static_y = y_cursor + style.margin.resolve(Side::Top, containing.width);

    // Horizontal resolution (§10.3.7, LTR: `left` wins over `right` when
    // both are declared and the width is specified).
    let left_specified = !matches!(style.offsets.left, Length::Auto);
    let right_specified = !matches!(style.offsets.right, Length::Auto);
    let specified_width = match style.width {
        Length::Px(value) => Some(value.max(0.0)),
        Length::Percent(percent) => Some((percent / 100.0 * cb_width).max(0.0)),
        Length::Auto => None,
    };
    let (content_width, border_box_x) = match specified_width {
        Some(width) => match (left_specified, right_specified) {
            (true, _) => (
                width,
                cb_x + margin_left + style.offsets.left.resolve(cb_width),
            ),
            (false, true) => (
                width,
                cb_x + cb_width
                    - margin_right
                    - style.offsets.right.resolve(cb_width)
                    - width
                    - chrome_horizontal,
            ),
            (false, false) => (width, static_x),
        },
        None => match (left_specified, right_specified) {
            // Both anchors: the width stretches between them.
            (true, true) => {
                let width = (cb_width
                    - margin_left
                    - margin_right
                    - chrome_horizontal
                    - style.offsets.left.resolve(cb_width)
                    - style.offsets.right.resolve(cb_width))
                .max(0.0);
                (
                    width,
                    cb_x + margin_left + style.offsets.left.resolve(cb_width),
                )
            }
            // One anchor: shrink-to-fit (the max-content measurement,
            // capped at the available width — the recorded v0
            // approximation).
            (true, false) | (false, true) => {
                let anchor_width = if left_specified {
                    style.offsets.left.resolve(cb_width)
                } else {
                    style.offsets.right.resolve(cb_width)
                };
                let available =
                    (cb_width - margin_left - margin_right - chrome_horizontal - anchor_width)
                        .max(0.0);
                let width = max_content_width(b, cb_width, text).min(available);
                let x = if left_specified {
                    cb_x + margin_left + anchor_width
                } else {
                    cb_x + cb_width - margin_right - anchor_width - width - chrome_horizontal
                };
                (width, x)
            }
            // No anchors: the static position.
            (false, false) => {
                let available =
                    (cb_width - margin_left - margin_right - chrome_horizontal).max(0.0);
                let width = max_content_width(b, cb_width, text).min(available);
                (width, static_x)
            }
        },
    };

    // Vertical resolution (§10.6.4). A definite-height anchor makes
    // `bottom` resolvable; an auto-height one falls back to the static
    // position (recorded).
    let specified_height = match style.height {
        Length::Px(value) if value.is_finite() && value > 0.0 => Some(value),
        _ => None,
    };
    let top_specified = !matches!(style.offsets.top, Length::Auto);
    let bottom_specified = !matches!(style.offsets.bottom, Length::Auto);
    let (mut border_box_y, reposition_after_measure) =
        match (specified_height, top_specified, bottom_specified) {
            (Some(_), true, _) => (
                cb_y + margin_top + style.offsets.top.resolve(cb_width),
                false,
            ),
            (Some(height), false, true) => match cb_height {
                Some(anchor_height) => (
                    cb_y + anchor_height
                        - margin_bottom
                        - style.offsets.bottom.resolve(cb_width)
                        - height
                        - chrome_vertical,
                    false,
                ),
                None => (static_y, false),
            },
            (Some(_), false, false) => (static_y, false),
            (None, true, _) => (
                cb_y + margin_top + style.offsets.top.resolve(cb_width),
                false,
            ),
            (None, false, true) => match cb_height {
                // Auto height + `bottom` + definite anchor: measure at
                // the static position, then re-lay-out at the resolved
                // y (layout is a pure function — the second pass is cheap).
                Some(_) => (static_y, true),
                None => (static_y, false),
            },
            (None, false, false) => (static_y, false),
        };

    let (mut laid, _) = layout_box_at(
        b,
        Containing::new(cb_width, cb_x),
        border_box_x,
        border_box_y,
        content_width,
        text,
        context,
    )?;
    if reposition_after_measure {
        let anchor_height =
            cb_height.expect("the reposition arm only fires with a definite height");
        let resolved_y = anchor_height + cb_y
            - margin_bottom
            - style.offsets.bottom.resolve(cb_width)
            - laid.border_box.height;
        if (resolved_y - border_box_y).abs() > f32::EPSILON {
            border_box_y = resolved_y;
            let (relaid, _) = layout_box_at(
                b,
                Containing::new(cb_width, cb_x),
                border_box_x,
                border_box_y,
                content_width,
                text,
                context,
            )?;
            laid = relaid;
        }
    }
    let margin_box_height = margin_top + laid.border_box.height + margin_bottom;
    Ok((laid, margin_box_height))
}

/// Lays out one box at an explicit border-box origin and content width
/// (leg 43): the geometry core both the generic block path (derived from
/// the containing block) and the table-cell path (sized to its column)
/// share. Returns the laid box plus its resolved margin-box height (the
/// cursor advance for the parent, D34: no margin collapsing).
pub(crate) fn layout_box_at(
    b: &LayoutBox,
    containing: Containing,
    border_box_x: f32,
    border_box_y: f32,
    content_width: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(LaidBox, f32), LayoutError> {
    let style = &b.style;
    let chrome = resolve_chrome(style, containing.width);
    let border_box_width = content_width + chrome.left + chrome.right;
    // Content top: inside border and padding; the inline/block cursor
    // advances through it (absolute y).
    let mut cursor = border_box_y + chrome.top;
    let content_x = border_box_x + chrome.left;
    let child_containing = Containing::new(content_width, content_x);

    // The positioning anchor (leg 46, D54): a positioned box anchors its
    // descendants to its padding box. The height is definite only with a
    // declared px height (an auto height is unknown until the children
    // have laid out — recorded).
    let own_anchor = (style.position != Position::Static).then(|| {
        let borders = resolve_border_widths(style, containing.width);
        let padding_top = style.padding.resolve(Side::Top, containing.width).max(0.0);
        let padding_bottom = style
            .padding
            .resolve(Side::Bottom, containing.width)
            .max(0.0);
        let height = match style.height {
            Length::Px(value) if value.is_finite() && value > 0.0 => {
                Some(value + padding_top + padding_bottom)
            }
            _ => None,
        };
        PositionAnchor {
            x: border_box_x + borders.0,
            y: border_box_y + borders.2,
            width: (border_box_width - borders.0 - borders.1).max(0.0),
            height,
        }
    });
    let context = PositionContext {
        anchor: own_anchor.as_ref().or(context.anchor),
        icb_width: context.icb_width,
    };

    let (children, next_cursor) = if style.display == Display::Table {
        // Leg 43 (D51): the table flow — captions, row strips, strays.
        layout_table_flow(b, &child_containing, content_x, cursor, text, &context)?
    } else if style.display == Display::Flex {
        // Leg 44 (D52): the flex row — grown items separated by gaps.
        crate::flex::layout_flex_flow(b, &child_containing, content_x, cursor, text, &context)?
    } else if style.display == Display::Grid {
        // Leg 45 (D53): the grid flow — track-sized columns, row-major
        // auto-flow items.
        crate::grid::layout_grid_flow(b, &child_containing, content_x, cursor, text, &context)?
    } else {
        layout_child_list(
            b.children.iter(),
            &child_containing,
            style.font_size_px,
            cursor,
            text,
            &context,
        )?
    };
    cursor = next_cursor;

    // Auto height fits the consumed content; fixed px heights win (v0:
    // overflow is ignored); percentage heights behave as auto (D34).
    let content_top = border_box_y + chrome.top;
    let content_height = match style.height {
        Length::Px(value) if value.is_finite() && value > 0.0 => value,
        _ => (cursor - content_top).max(0.0),
    };
    let border_box_height = content_height + chrome.top + chrome.bottom;

    let laid = LaidBox {
        style: style.clone(),
        border_box: RectF {
            x: border_box_x,
            y: border_box_y,
            width: border_box_width,
            height: border_box_height,
        },
        children,
        media: b.media.clone(),
    };
    let margin_top = style.margin.resolve(Side::Top, containing.width);
    let margin_bottom = style.margin.resolve(Side::Bottom, containing.width);
    Ok((laid, margin_top + border_box_height + margin_bottom))
}

/// Measures an item's max-content width (leg 44, D52; shared with the grid
/// algorithm at leg 45, D53): the widest line of its inline content, or the
/// widest nested block's outer max-content width. The measurement shapes at
/// an infinite line width, so wrapping never hides a wider line. Empty
/// content measures 0.
pub(crate) fn max_content_width(
    item: &LayoutBox,
    containing_width: f32,
    text: &TextLayout<'_>,
) -> f32 {
    let mut widest: f32 = 0.0;
    for child in &item.children {
        let width = match child {
            BoxChild::Inline(segments) => {
                let mut width: f32 = 0.0;
                for segment in segments {
                    let joined: String = segment.runs.iter().map(|run| run.text.as_str()).collect();
                    if joined.is_empty() {
                        continue;
                    }
                    // An infinite max width is the seam's "no wrapping"
                    // mode (D31): every word stays on one line.
                    if let Ok(paragraph) = layout_lines(
                        text.font_data,
                        text.face_index,
                        &joined,
                        TextDirection::LeftToRight,
                        item.style.font_size_px,
                        f32::INFINITY,
                    ) {
                        width = width.max(
                            paragraph
                                .lines
                                .iter()
                                .map(|line| line.width_px)
                                .fold(0.0, f32::max),
                        );
                    }
                }
                width
            }
            BoxChild::Block(block) => {
                let chrome = resolve_chrome(&block.style, containing_width);
                let margin_left = block
                    .style
                    .margin
                    .resolve(Side::Left, containing_width)
                    .max(0.0);
                let margin_right = block
                    .style
                    .margin
                    .resolve(Side::Right, containing_width)
                    .max(0.0);
                max_content_width(block, containing_width, text)
                    + chrome.left
                    + chrome.right
                    + margin_left
                    + margin_right
            }
        };
        widest = widest.max(width);
    }
    widest
}

/// Lays out a list of box-tree children (blocks recursing, inline groups
/// flowing through [`layout_inline_segment`] at the containing block's
/// `font_size_px`) at `cursor`, returning the laid children and the
/// advanced cursor. The generic block loop and the table flow's
/// caption/stray paths share it (leg 43).
pub(crate) fn layout_child_list<'a>(
    children: impl Iterator<Item = &'a BoxChild>,
    containing: &Containing,
    font_size_px: f32,
    cursor: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(Vec<LaidChild>, f32), LayoutError> {
    let mut cursor = cursor;
    let mut laid_children = Vec::new();
    for child in children {
        match child {
            BoxChild::Inline(segments) => {
                let mut laid_segments = Vec::with_capacity(segments.len());
                for segment in segments {
                    let (laid_segment, height) = layout_inline_segment(
                        segment,
                        cursor,
                        font_size_px,
                        containing.width,
                        containing.x,
                        text,
                    )?;
                    cursor += height;
                    laid_segments.push(laid_segment);
                }
                laid_children.push(LaidChild::Inline(LaidInline {
                    left: containing.x,
                    segments: laid_segments,
                }));
            }
            BoxChild::Block(child_box) => {
                let (laid, margin_box_height) =
                    layout_box(child_box, *containing, cursor, text, context)?;
                // Out-of-flow boxes (leg 46, D54) never advance the
                // cursor: they leave the normal flow.
                if !is_out_of_flow(child_box) {
                    cursor += margin_box_height;
                }
                laid_children.push(LaidChild::Block(laid));
            }
        }
    }
    Ok((laid_children, cursor))
}

/// Lays out one `<br>`-delimited segment of inline content at `cursor`
/// inside a block's content area (leg 43: the D39/D45 machinery extracted
/// from the block loop so the table flow's stray path shares it). The
/// segment shapes at `font_size_px` (the containing block's — D39's
/// per-inline styling refinement stands). Returns the laid segment plus
/// the height it consumed.
fn layout_inline_segment(
    segment: &InlineSegment,
    mut cursor: f32,
    font_size_px: f32,
    content_width: f32,
    content_x: f32,
    text: &TextLayout<'_>,
) -> Result<(LaidSegment, f32), LayoutError> {
    let start = cursor;
    if segment.runs.is_empty() {
        // A `<br>`-closed empty segment: one blank line at
        // the block's font metrics (D34/D39).
        let blank = LaidLine {
            baseline_y: cursor + text.ascent_per_em * font_size_px,
            line: LineBox {
                glyphs: Vec::new(),
                width_px: 0.0,
            },
        };
        cursor += text.line_height_per_em * font_size_px;
        return Ok((
            LaidSegment {
                lines: vec![blank],
                runs: Vec::new(),
            },
            cursor - start,
        ));
    }
    let text_fits = font_size_px.is_finite() && font_size_px > 0.0;
    let width_fits = content_width.is_finite() && content_width > 0.0;
    if !(text_fits && width_fits) {
        // Otherwise (zero width or font size): the segment
        // contributes no lines — the v0 guard (D34).
        return Ok((
            LaidSegment {
                lines: Vec::new(),
                runs: Vec::new(),
            },
            0.0,
        ));
    }
    // D39: the runs' texts concatenate to the segment's
    // normalized text (the box tree's guarantee); shape at the block's font size and attribute glyphs back to
    // runs by cluster containment.
    let joined: String = segment.runs.iter().map(|run| run.text.as_str()).collect();
    let mut ranges = Vec::with_capacity(segment.runs.len());
    let mut offset = 0usize;
    for run in &segment.runs {
        ranges.push(offset..offset + run.text.len());
        offset += run.text.len();
    }
    let paragraph = layout_lines(
        text.font_data,
        text.face_index,
        &joined,
        TextDirection::LeftToRight,
        font_size_px,
        content_width,
    )
    .map_err(LayoutError::Text)?;
    let line_height_px = paragraph.line_height_px;
    let ascent_px = text.ascent_per_em * font_size_px;
    // D45: intrinsic control boxes — an empty-valued
    // control run (intrinsic-marked with empty text)
    // lays out as a fixed-width box at its pen position
    // instead of shaped text (there is none). A box-only
    // segment (no shaped text at all) gets one synthesized
    // blank line.
    let control_box_width = INTRINSIC_BOX_WIDTH_EM * font_size_px;
    let mut line_boxes: Vec<LineBox> = paragraph.lines;
    if line_boxes.is_empty()
        && segment
            .runs
            .iter()
            .any(|run| run.intrinsic_box && run.text.is_empty())
    {
        line_boxes.push(LineBox {
            glyphs: Vec::new(),
            width_px: 0.0,
        });
    }
    // Assign each box to a line: the first line with a glyph
    // at or after the run's offset, else the last line (the
    // box ends the segment's text).
    let assignments: Vec<(usize, usize, usize)> = segment
        .runs
        .iter()
        .enumerate()
        .filter(|(_, run)| run.intrinsic_box && run.text.is_empty())
        .map(|(run_index, _)| {
            let offset = ranges[run_index].start;
            let line_index = line_boxes
                .iter()
                .position(|line| {
                    line.glyphs
                        .iter()
                        .any(|placed| placed.glyph.cluster as usize >= offset)
                })
                .unwrap_or(line_boxes.len() - 1);
            (line_index, run_index, offset)
        })
        .collect();
    let mut laid_runs: Vec<LaidRun> = segment
        .runs
        .iter()
        .map(|run| LaidRun {
            text: run.text.clone(),
            style: run.style.clone(),
            identity: run.identity.clone(),
            intrinsic_box: run.intrinsic_box,
            fragments: Vec::new(),
        })
        .collect();
    let mut lines = Vec::with_capacity(line_boxes.len());
    for (line_index, mut line) in line_boxes.into_iter().enumerate() {
        let baseline_y = cursor + ascent_px;
        // Place this line's intrinsic boxes (run order): each
        // at its pen — the original glyph positions plus the
        // prior boxes' widths on this line — then shift the
        // glyphs at or after each box's offset past it, so
        // following content clears the box (v0: the box does
        // not participate in line breaking; recorded).
        let mut extra = 0.0;
        for &(box_line, run_index, offset) in &assignments {
            if box_line != line_index {
                continue;
            }
            let pen = pen_at(&line.glyphs, offset, font_size_px, text.units_per_em) + extra;
            laid_runs[run_index].fragments.push(RectF {
                x: content_x + pen,
                y: baseline_y - ascent_px,
                width: control_box_width,
                height: text.em_height_per_em * font_size_px,
            });
            extra += control_box_width;
        }
        if extra > 0.0 {
            for placed in &mut line.glyphs {
                let cluster = placed.glyph.cluster as usize;
                let boxes_before = assignments
                    .iter()
                    .filter(|&&(bl, _, o)| bl == line_index && o <= cluster)
                    .count();
                placed.x_px += boxes_before as f32 * control_box_width;
            }
        }
        for (run_index, range) in ranges.iter().enumerate() {
            if let Some(fragment) = run_fragment(
                &line,
                &joined,
                range.clone(),
                content_x,
                baseline_y,
                ascent_px,
                text.em_height_per_em * font_size_px,
                font_size_px,
                text.units_per_em,
            ) {
                laid_runs[run_index].fragments.push(fragment);
            }
        }
        cursor += line_height_px;
        lines.push(LaidLine { baseline_y, line });
    }
    Ok((
        LaidSegment {
            lines,
            runs: laid_runs,
        },
        cursor - start,
    ))
}

/// Lays out a `display: table` box's content (leg 43, D51): caption
/// blocks first, then the row strips (row groups expanded to their rows),
/// then the stray children below. Returns the laid children and the
/// advanced cursor.
fn layout_table_flow(
    table: &LayoutBox,
    child_containing: &Containing,
    content_x: f32,
    cursor: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(Vec<LaidChild>, f32), LayoutError> {
    let mut captions: Vec<&BoxChild> = Vec::new();
    let mut rows: Vec<&LayoutBox> = Vec::new();
    let mut strays: Vec<&BoxChild> = Vec::new();
    collect_table_participants(&table.children, &mut captions, &mut rows, &mut strays);

    let mut laid_children = Vec::new();
    // Captions: generic blocks above the rows (v0 keeps them inside the
    // table's content box — the UA caption box outside it is recorded).
    let (caption_children, mut cursor) = layout_child_list(
        captions.into_iter(),
        child_containing,
        table.style.font_size_px,
        cursor,
        text,
        context,
    )?;
    laid_children.extend(caption_children);

    // Columns: the widest row's cell count; equal column widths split the
    // table's content width (v0: no content-based auto sizing — recorded).
    let column_count = rows
        .iter()
        .map(|row| row.children.iter().filter(|child| is_cell(child)).count())
        .max()
        .unwrap_or(0);
    let col_width = if column_count > 0 {
        child_containing.width / column_count as f32
    } else {
        0.0
    };
    for row in rows {
        let (row_laid, height) = layout_row_strip(
            row,
            col_width,
            content_x,
            cursor,
            child_containing.width,
            text,
            context,
        )?;
        cursor += height;
        laid_children.push(LaidChild::Block(row_laid));
    }

    // Strays: the remaining children (blocks and inline groups) below the
    // rows — the v0 total path for the invalid shapes, no content dropped.
    let (stray_children, cursor) = layout_child_list(
        strays.into_iter(),
        child_containing,
        table.style.font_size_px,
        cursor,
        text,
        context,
    )?;
    laid_children.extend(stray_children);
    Ok((laid_children, cursor))
}

/// Partitions a table's children into captions, rows (row groups expanded
/// recursively — their non-row children join the strays), and strays
/// (leg 43, D51). Source order is preserved within each bucket.
fn collect_table_participants<'a>(
    children: &'a [BoxChild],
    captions: &mut Vec<&'a BoxChild>,
    rows: &mut Vec<&'a LayoutBox>,
    strays: &mut Vec<&'a BoxChild>,
) {
    for child in children {
        if let BoxChild::Block(block) = child {
            match block.style.display {
                Display::TableCaption => captions.push(child),
                Display::TableRow => rows.push(block),
                Display::TableRowGroup => {
                    collect_table_participants(&block.children, captions, rows, strays)
                }
                _ => strays.push(child),
            }
        } else {
            strays.push(child);
        }
    }
}

/// Whether a box-tree child is a table cell (leg 43, D51). Out-of-flow
/// boxes are never cells (leg 46, D54): a positioned "cell" joins the row's
/// strays, resolving against its containing block like any stray.
fn is_cell(child: &BoxChild) -> bool {
    matches!(child, BoxChild::Block(block)
        if block.style.display == Display::TableCell && !is_out_of_flow(block))
}

/// Lays out one table row as a horizontal strip of cell boxes (leg 43,
/// D51): each cell's border box spans its column's width, its content
/// width is the column minus the cell's horizontal chrome, and the row's
/// non-cell children lay out below the strip. The row's own margin/
/// padding/border are ignored for geometry (recorded); its background/
/// border still paint over the strip rect (the generic paint). Returns
/// the laid row box plus its height.
fn layout_row_strip(
    row: &LayoutBox,
    col_width: f32,
    row_x: f32,
    row_y: f32,
    row_width: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(LaidBox, f32), LayoutError> {
    let containing = Containing::new(row_width, row_x);
    let mut cells: Vec<LaidBox> = Vec::new();
    let mut strip_height: f32 = 0.0;
    let mut strays: Vec<&BoxChild> = Vec::new();
    for child in &row.children {
        if is_cell(child) {
            let BoxChild::Block(cell) = child else {
                unreachable!("is_cell checked")
            };
            // The cell's border box spans its column; the column's width
            // is the percentage basis for the cell's chrome (v0).
            let column = cells.len();
            let cell_x = row_x + column as f32 * col_width;
            let chrome = resolve_chrome(&cell.style, col_width);
            let content_width = (col_width - chrome.left - chrome.right).max(0.0);
            // A relative cell shifts by its offsets (leg 46, D54).
            let (shift_x, shift_y) = relative_shift(&cell.style, col_width);
            let (laid, _) = layout_box_at(
                cell,
                Containing::new(col_width, cell_x),
                cell_x + shift_x,
                row_y + shift_y,
                content_width,
                text,
                context,
            )?;
            strip_height = strip_height.max(laid.border_box.height);
            cells.push(laid);
        } else {
            strays.push(child);
        }
    }
    // The row's non-cell children stack below the strip.
    let (stray_children, stray_cursor) = layout_child_list(
        strays.into_iter(),
        &containing,
        row.style.font_size_px,
        row_y + strip_height,
        text,
        context,
    )?;
    let height = strip_height + (stray_cursor - (row_y + strip_height)).max(0.0);
    let mut children: Vec<LaidChild> = cells.into_iter().map(LaidChild::Block).collect();
    children.extend(stray_children);
    let laid = LaidBox {
        style: row.style.clone(),
        border_box: RectF {
            x: row_x,
            y: row_y,
            width: row_width,
            height,
        },
        children,
        media: row.media.clone(),
    };
    Ok((laid, height))
}
/// The v0 intrinsic width of an empty control's box (leg 30, D45): 10 em
/// — a barebones stand-in for the UA default input width (the `size`
/// attribute is not honored; a recorded refinement).
const INTRINSIC_BOX_WIDTH_EM: f32 = 10.0;

/// One run's hit fragment on a laid line (D39): the absolute rectangle
/// spanning the run's non-whitespace glyphs on the line — from the leftmost
/// glyph's pen to the rightmost glyph's advance point, over the font's
/// content area (ascent above, descent below the baseline). Returns None
/// when the run has no non-whitespace glyph on the line.
#[allow(clippy::too_many_arguments)]
fn run_fragment(
    line: &LineBox,
    joined: &str,
    range: std::ops::Range<usize>,
    content_x: f32,
    baseline_y: f32,
    ascent_px: f32,
    em_height_px: f32,
    size_px: f32,
    units_per_em: f32,
) -> Option<RectF> {
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for placed in &line.glyphs {
        let cluster = placed.glyph.cluster as usize;
        if !range.contains(&cluster) {
            continue;
        }
        // Whitespace glyphs (attributed gap spaces) do not extend the
        // fragment: the hit region covers the run's ink, not its gaps.
        if joined[cluster..].starts_with(char::is_whitespace) {
            continue;
        }
        left = left.min(placed.x_px);
        let advance = placed.glyph.x_advance as f32 * size_px / units_per_em;
        right = right.max(placed.x_px + advance);
    }
    if left.is_infinite() {
        return None;
    }
    Some(RectF {
        x: content_x + left,
        y: baseline_y - ascent_px,
        width: right - left,
        height: em_height_px,
    })
}

/// The pen x at a byte offset of the shaped text on a laid line (internal,
/// leg 30/D45): the first glyph at or after the offset's pen; the last
/// glyph's advance point when the offset ends the line; 0 for a glyph-less
/// line. Glyphs are in logical order (clusters ascend in LTR — v0 shapes
/// LTR).
fn pen_at(glyphs: &[PlacedGlyph], offset: usize, size_px: f32, units_per_em: f32) -> f32 {
    for placed in glyphs {
        if placed.glyph.cluster as usize >= offset {
            return placed.x_px;
        }
    }
    glyphs.last().map_or(0.0, |placed| {
        placed.x_px + placed.glyph.x_advance as f32 * size_px / units_per_em
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::box_tree::set_run_text;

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

    /// The fixture font's em height (ascent - descent) in px at `size_px`
    /// (D39's hit-fragment height).
    fn em_height(size_px: f32) -> f32 {
        let metrics = font_metrics(FONT, 0).unwrap();
        metrics.height() * size_px / metrics.units_per_em
    }

    /// The first block child's laid inline group (panicking otherwise).
    fn inline_of(root: &LayoutResult) -> &LaidInline {
        let LaidChild::Block(block) = &root.root.children[0] else {
            panic!("expected a block child");
        };
        match &block.children[0] {
            LaidChild::Inline(inline) => inline,
            other => panic!("expected inline content, found {other:?}"),
        }
    }

    /// Asserts two floats agree within the f32 accumulation tolerance.
    fn assert_close(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "{what}: {actual} vs {expected}"
        );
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
        assert_eq!(
            inline_of(&result).left,
            12.0,
            "content left = border box + border + padding"
        );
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
        let inline = inline_of(&result);
        assert_eq!(inline.segments.len(), 1);
        let segment = &inline.segments[0];
        assert_eq!(segment.lines.len(), 1, "ABC fits on one line");
        let line = &segment.lines[0];
        assert_eq!(
            line.baseline_y,
            ascent(16.0),
            "baseline = content top + ascent"
        );
        assert!(!line.line.glyphs.is_empty());
        assert!(line.line.width_px > 0.0);
        // D39: the bare text is one run with no identity and one fragment
        // spanning its glyphs.
        assert_eq!(segment.runs.len(), 1);
        assert_eq!(segment.runs[0].text, "ABC");
        assert!(segment.runs[0].identity.is_none());
        assert_eq!(segment.runs[0].fragments.len(), 1);
        let fragment = &segment.runs[0].fragments[0];
        assert_eq!(fragment.x, 0.0);
        assert_eq!(fragment.y, line.baseline_y - ascent(16.0));
        assert_eq!(fragment.height, em_height(16.0));
        assert!(fragment.width > 0.0);
    }

    #[test]
    fn should_attribute_glyphs_to_inline_runs() {
        // 16 px em (k = 0.016: A=8.0, B=9.6, space .notdef=4.8). "AB AB"
        // on one line: A@0 B@8 sp@17.6 A@22.4 B@30.4. Runs "AB " [0,3)
        // and "AB" [3,5); the gap space (cluster 2) is whitespace and
        // extends no fragment.
        let result = layout_html("<body><div>AB <span>AB</span></div></body>", 640.0).unwrap();
        let segment = &inline_of(&result).segments[0];
        let runs = &segment.runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, "AB ");
        assert_eq!(runs[1].text, "AB");
        assert_eq!(runs[0].fragments.len(), 1);
        assert_eq!(runs[1].fragments.len(), 1);
        assert_close(runs[0].fragments[0].x, 0.0, "first run left");
        assert_close(runs[0].fragments[0].width, 17.6, "first run spans A+B");
        assert_close(
            runs[1].fragments[0].x,
            22.4,
            "second run starts after the gap",
        );
        assert_close(runs[1].fragments[0].width, 17.6, "second run spans A+B");
        // Both fragments sit on the same line's content area.
        assert_eq!(
            runs[0].fragments[0].y, runs[1].fragments[0].y,
            "same line, same content area"
        );
    }

    #[test]
    fn should_produce_one_fragment_per_line_for_a_wrapped_run() {
        // Width 40 px: "AB " + the span's first "AB" fit line 1 (17.6 +
        // 4.8 + 17.6 = 40.0 in f32, pinned by probe); the span's second
        // "AB" takes line 2 — the span's run touches both lines.
        let result = layout_html(
            "<body><style>div { width: 40px }</style>\
             <div>AB <span>AB AB</span></div></body>",
            640.0,
        )
        .unwrap();
        let segment = &inline_of(&result).segments[0];
        assert_eq!(
            segment.lines.len(),
            2,
            "two words fit line 1, the third wraps"
        );
        assert_eq!(
            segment.runs[0].fragments.len(),
            1,
            "the first run stays on line 1"
        );
        assert_eq!(
            segment.runs[1].fragments.len(),
            2,
            "the span's run touches lines 1 and 2"
        );
        // The line-1 span fragment starts after the first word + gap; the
        // line-2 fragment starts at the content left.
        assert_close(segment.runs[1].fragments[0].x, 22.4, "line-1 span fragment");
        assert_close(segment.runs[1].fragments[1].x, 0.0, "line-2 span fragment");
        // Fragments stack with the lines: fragment y follows the baseline.
        let y0 = segment.runs[1].fragments[0].y;
        let y1 = segment.runs[1].fragments[1].y;
        assert_close(y1 - y0, line_height(16.0), "fragments stack by line height");
    }

    #[test]
    fn should_capture_link_geometry_for_hit_testing() {
        // The links fixture's shape in miniature: an anchor's run carries
        // its identity and a fragment spanning its text.
        let result = layout_html(
            "<body><ul><li><a href=\"basic.html\">Basic page</a></li></ul></body>",
            640.0,
        )
        .unwrap();
        // body → ul (block) → li (block) → the anchor's inline run.
        let LaidChild::Block(ul) = &result.root.children[0] else {
            panic!("expected the ul block");
        };
        let LaidChild::Block(li) = &ul.children[0] else {
            panic!("expected the li block");
        };
        let LaidChild::Inline(inline) = &li.children[0] else {
            panic!("expected inline content in the li");
        };
        let run = &inline.segments[0].runs[0];
        assert_eq!(run.text, "Basic page");
        assert_eq!(
            run.identity,
            Some(RunIdentity {
                tag: "a".to_owned(),
                index: 3,
                href: Some("basic.html".to_owned()),
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
        assert_eq!(run.fragments.len(), 1, "short text stays on one line");
        assert_eq!(run.fragments[0].x, 0.0);
        assert!(run.fragments[0].width > 0.0);
    }

    #[test]
    fn should_leave_no_geometry_when_the_content_width_is_zero() {
        // The v0 guard (D34): zero width fits nothing — no lines and no
        // hit fragments (D39).
        let result = layout_html("<body><div>AB</div></body>", 0.0).unwrap();
        let inline = inline_of(&result);
        assert!(inline.segments[0].lines.is_empty());
        assert!(inline.segments[0].runs.is_empty());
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
        let segment = &inline_of(&result).segments[0];
        assert_eq!(segment.lines.len(), 3, "one line per forced word");
        // Lines stack by the line height (f32 accumulation tolerance: the
        // baseline difference sums float additions, D30 pen policy).
        let diff = segment.lines[1].baseline_y - segment.lines[0].baseline_y;
        assert!(
            (diff - line_height(16.0)).abs() < 1e-4,
            "line stacking: {diff} vs {}",
            line_height(16.0)
        );
    }

    #[test]
    fn should_render_br_segments_as_lines_and_blank_lines() {
        let result = layout_html("<body><div>A<br>B</div></body>", 640.0).unwrap();
        let inline = inline_of(&result);
        assert_eq!(inline.segments.len(), 2, "one segment per <br> boundary");
        assert_eq!(inline.segments[0].lines.len(), 1);
        assert_eq!(inline.segments[1].lines.len(), 1);

        let result = layout_html("<body><div>A<br><br>B</div></body>", 640.0).unwrap();
        let inline = inline_of(&result);
        assert_eq!(
            inline.segments.len(),
            3,
            "the doubled break is a blank segment"
        );
        let blank = &inline.segments[1];
        assert_eq!(blank.lines.len(), 1, "the blank line renders");
        assert!(
            blank.lines[0].line.glyphs.is_empty(),
            "the blank line has no glyphs"
        );
        assert_eq!(blank.lines[0].line.width_px, 0.0);
        assert!(blank.runs.is_empty(), "a blank segment carries no runs");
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
        assert_eq!(
            inline_of(&result).left,
            12.0,
            "content left = border (2) + padding (10)"
        );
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
        assert!(
            inline_of(&result).segments[0].lines.is_empty(),
            "zero width fits nothing (v0 guard, D34)"
        );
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

    // Leg 24 (form editing): `layout_tree` lays out a kept box tree directly
    // (the app re-layouts after editing a control's value text), and the
    // edited run's new text shapes with fresh hit geometry.

    #[test]
    fn should_layout_a_kept_tree_equally_to_the_document_entry() {
        let document =
            rowser_dom::parse("<body><div><input type=\"text\" value=\"AB\"></div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let via_document = layout(&document, &sheet, 640.0, &ctx()).unwrap();
        let via_tree = layout_tree(&build(&document, &sheet), 640.0, &ctx()).unwrap();
        assert_eq!(
            via_document, via_tree,
            "the split halves compose identically"
        );
    }

    #[test]
    fn should_shape_an_edited_run_text_over_a_relaid_tree() {
        // The form-edit re-layout path: set_run_text rewrites the control
        // run's value, layout_tree shapes the new text, and the run's
        // fragment covers the new ink (A+B+C = 8.0 + 9.6 + 11.2 px at
        // 16 px em; the root-level inline group names the run [0, 0, 0]).
        let document = rowser_dom::parse("<body><input type=\"text\" value=\"AB\"></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let mut tree = build(&document, &sheet);
        assert!(set_run_text(&mut tree, &[0, 0, 0], "ABC"));
        let result = layout_tree(&tree, 640.0, &ctx()).unwrap();
        let LaidChild::Inline(inline) = &result.root.children[0] else {
            panic!("expected the root's inline group");
        };
        let run = &inline.segments[0].runs[0];
        assert_eq!(run.text, "ABC");
        assert_eq!(
            run.fragments,
            vec![RectF {
                x: 0.0,
                y: 0.0,
                width: 28.8,
                height: 16.0,
            }],
            "the fragment spans the edited ink"
        );
    }

    // --- Intrinsic control boxes (leg 30, D45) ----------------------------------
    //
    // An empty-valued control run lays out as a fixed-width (10 em) box at
    // its pen position: the box fragment replaces the (nonexistent) text
    // fragment, and the box width shifts the line's glyphs at or after the
    // run's offset so following content clears it. A box-only segment (no
    // shaped text) gets one synthesized blank line.

    /// The intrinsic box width in px at `size_px` (10 em, D45).
    fn control_box_width(size_px: f32) -> f32 {
        10.0 * size_px
    }

    #[test]
    fn should_lay_out_an_empty_control_as_an_intrinsic_box() {
        // <p>AB <input></p>: joined "AB" (A 8.0 + B 9.6) — the run's
        // offset ends the text, so the box sits at the last advance point.
        let result = layout_html("<body><p>AB <input type=\"text\"></p></body>", 640.0)
            .expect("layout must not fail");
        let segment = &inline_of(&result).segments[0];
        assert_eq!(segment.runs.len(), 2);
        assert_eq!(segment.runs[1].text, "");
        assert!(segment.runs[1].intrinsic_box);
        assert_eq!(segment.runs[1].fragments.len(), 1, "one box fragment");
        let fragment = segment.runs[1].fragments[0];
        assert_close(fragment.x, 17.6, "the box sits at the pen after \"AB\"");
        assert_close(fragment.y, 0.0, "the box spans the line's content area");
        assert_close(fragment.width, control_box_width(16.0), "10 em wide");
        assert_close(fragment.height, em_height(16.0), "one em tall");
        // The text run's fragment is untouched by the box.
        assert_close(segment.runs[0].fragments[0].width, 17.6, "the AB ink");
    }

    #[test]
    fn should_shift_following_text_past_an_intrinsic_box() {
        // <p>AB <input> CD</p>: joined "AB CD" — the box's offset is 3
        // (after "AB "); the first glyph at or after it is 'C' at 22.4,
        // so the box lands there and C/D shift past the 160 px width.
        let result = layout_html("<body><p>AB <input type=\"text\"> CD</p></body>", 640.0)
            .expect("layout must not fail");
        let segment = &inline_of(&result).segments[0];
        let fragment = segment.runs[1].fragments[0];
        assert_close(fragment.x, 22.4, "the box sits at the pen after the gap");
        assert_close(fragment.width, control_box_width(16.0), "10 em wide");
        let cd = &segment.runs[2].fragments[0];
        assert_close(cd.x, 182.4, "CD clears the box (22.4 + 160)");
        // C maps (700 units = 11.2 px); D is unmapped (.notdef, 300 units
        // = 4.8 px — D39's advance table), so the fragment spans 16.0.
        assert_close(cd.width, 16.0, "C 11.2 + .notdef 4.8 past the shift");
    }

    #[test]
    fn should_lay_out_a_lone_empty_control_on_its_own_line() {
        // <p><input></p>: no shaped text at all — one synthesized blank
        // line carries the box at the content origin.
        let result = layout_html("<body><p><input type=\"text\"></p></body>", 640.0)
            .expect("layout must not fail");
        let segment = &inline_of(&result).segments[0];
        assert_eq!(segment.lines.len(), 1, "the synthesized blank line");
        let fragment = segment.runs[0].fragments[0];
        assert_close(fragment.x, 0.0, "the box at the content origin");
        assert_close(fragment.y, 0.0, "the line's content area");
        assert_close(fragment.width, control_box_width(16.0), "10 em wide");
        assert_close(fragment.height, em_height(16.0), "one em tall");
    }

    #[test]
    fn should_place_two_adjacent_empty_controls_side_by_side() {
        // Both runs sit at offset 0 with no glyphs: the first box takes
        // the origin, the second clears it (the prior boxes' widths).
        let result = layout_html(
            "<body><p><input type=\"text\"><input type=\"text\"></p></body>",
            640.0,
        )
        .expect("layout must not fail");
        let segment = &inline_of(&result).segments[0];
        assert_eq!(segment.lines.len(), 1);
        let first = segment.runs[0].fragments[0];
        let second = segment.runs[1].fragments[0];
        assert_close(first.x, 0.0, "the first box at the origin");
        assert_close(second.x, control_box_width(16.0), "the second clears it");
    }

    #[test]
    fn should_not_box_a_value_carrying_control() {
        // The box geometry applies only while the run's text is empty:
        // a valued control shapes its text like any run (D41/D42).
        let result = layout_html(
            "<body><p><input type=\"text\" value=\"A\"></p></body>",
            640.0,
        )
        .expect("layout must not fail");
        let segment = &inline_of(&result).segments[0];
        let fragment = segment.runs[0].fragments[0];
        assert_close(fragment.x, 0.0, "the A ink at the origin");
        assert_close(fragment.width, 8.0, "A's advance, not the box width");
    }

    // ---- Flex layout v0 (leg 44) ----

    /// The flex container's item boxes (panicking otherwise).
    fn flex_items(container: &LaidBox) -> Vec<&LaidBox> {
        container
            .children
            .iter()
            .map(|child| match child {
                LaidChild::Block(item) => item,
                other => panic!("expected flex items, found {other:?}"),
            })
            .collect()
    }

    #[test]
    fn should_lay_out_flex_items_in_a_row_and_share_grown_space() {
        // `.row { display: flex; gap: 8px }` + `.row > div { flex: 1;
        // padding: 12px }`: three zero-basis items share 640 - 2×8 = 624
        // px of outer space — 208 px border boxes each.
        let result = layout_html(
            "<body><style>.row { display: flex; gap: 8px }\n\
             .row > div { flex: 1; padding: 12px }\n\
             </style><div class=\"row\"><div>A</div><div>B</div><div>C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(row) = &result.root.children[0] else {
            panic!("expected the flex row");
        };
        let items = flex_items(row);
        assert_eq!(items.len(), 3);
        assert_close(row.border_box.width, 640.0, "the row fills the viewport");
        assert_close(
            row.border_box.height,
            24.0 + line_height(16.0),
            "padding + one line",
        );
        for (index, item) in items.iter().enumerate() {
            assert_close(item.border_box.x, index as f32 * 216.0, "item x");
            assert_close(item.border_box.width, 208.0, "grown border box");
            assert_close(item.border_box.y, 0.0, "one horizontal row");
        }
        let LaidChild::Inline(inline) = &items[1].children[0] else {
            panic!("expected the middle item's inline content");
        };
        assert_close(inline.left, 228.0, "content starts inside the padding");
    }

    #[test]
    fn should_size_a_non_growing_flex_item_to_its_content() {
        // No `flex` declaration: flex-basis is auto, so the first item
        // measures its content ("AB" = 17.6 px) and the fixed-width item
        // keeps its 100 px content width.
        let result = layout_html(
            "<body><style>.row { display: flex } .b { width: 100px }</style>\n\
             <div class=\"row\"><div>AB</div><div class=\"b\">C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(row) = &result.root.children[0] else {
            panic!("expected the flex row");
        };
        let items = flex_items(row);
        assert_close(items[0].border_box.width, 17.6, "the content width");
        assert_close(items[1].border_box.x, 17.6, "the second item follows");
        assert_close(items[1].border_box.width, 100.0, "the fixed width");
    }

    #[test]
    fn should_keep_anonymous_inline_content_as_a_flex_item() {
        // Inline children become anonymous flex items (the CSS anonymous
        // flex-item rule) instead of disappearing or breaking the row.
        let result = layout_html(
            "<body><style>.row { display: flex; gap: 4px } .b { width: 40px }</style>\n\
             <div class=\"row\"><span>AB</span><div class=\"b\">C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(row) = &result.root.children[0] else {
            panic!("expected the flex row");
        };
        let items = flex_items(row);
        assert_eq!(items.len(), 2);
        assert_close(items[0].border_box.width, 17.6, "the span's content");
        assert_close(items[1].border_box.x, 21.6, "the gap separates them");
        assert_close(items[1].border_box.width, 40.0, "the fixed width");
    }

    // ---- Grid layout v0 (leg 45, D53) ----

    /// The grid container's item boxes (panicking otherwise).
    fn grid_items(container: &LaidBox) -> Vec<&LaidBox> {
        container
            .children
            .iter()
            .map(|child| match child {
                LaidChild::Block(item) => item,
                other => panic!("expected grid items, found {other:?}"),
            })
            .collect()
    }

    #[test]
    fn should_lay_out_grid_items_in_tracks_and_share_fr_space() {
        // `repeat(3, 1fr)` + gap 8: three equal tracks share
        // 640 - 2×8 = 624 px — 208 px border boxes each (the 24 px
        // padding rides inside the track), placed at the column origins.
        let result = layout_html(
            "<body><style>.g { display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px }\n\
             .g > div { padding: 12px }\n\
             </style><div class=\"g\"><div>A</div><div>B</div><div>C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        let items = grid_items(grid);
        assert_eq!(items.len(), 3);
        assert_close(grid.border_box.width, 640.0, "the grid fills the viewport");
        assert_close(
            grid.border_box.height,
            24.0 + line_height(16.0),
            "padding + one line",
        );
        for (index, item) in items.iter().enumerate() {
            assert_close(item.border_box.x, index as f32 * 216.0, "item x");
            assert_close(item.border_box.width, 208.0, "the track border box");
            assert_close(item.border_box.y, 0.0, "one horizontal row");
        }
    }

    #[test]
    fn should_size_fixed_auto_and_fr_grid_tracks() {
        // `100px auto 1fr`: the auto track measures its item's content
        // ("AB" = 17.6 px) and the fr track takes the remainder.
        let result = layout_html(
            "<body><style>.g { display: grid; grid-template-columns: 100px auto 1fr }</style>\n\
             <div class=\"g\"><div>A</div><div>AB</div><div>C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        let items = grid_items(grid);
        assert_close(items[0].border_box.width, 100.0, "the fixed track");
        assert_close(items[1].border_box.x, 100.0, "after the fixed track");
        assert_close(items[1].border_box.width, 17.6, "the auto track's content");
        assert_close(items[2].border_box.x, 117.6, "after the auto track");
        assert_close(items[2].border_box.width, 522.4, "the fr remainder");
    }

    #[test]
    fn should_wrap_grid_items_into_implicit_rows() {
        // Two columns, three items: the third wraps to a second row
        // below the first row's height plus the gap.
        let result = layout_html(
            "<body><style>.g { display: grid; grid-template-columns: 1fr 1fr; gap: 4px }</style>\n\
             <div class=\"g\"><div>A</div><div>B</div><div>C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        let items = grid_items(grid);
        assert_close(items[0].border_box.y, 0.0, "the first row");
        assert_close(items[1].border_box.x, 322.0, "the second column");
        assert_close(items[1].border_box.y, 0.0, "the first row");
        assert_close(items[2].border_box.x, 0.0, "the wrapped item restarts");
        assert_close(
            items[2].border_box.y,
            line_height(16.0) + 4.0,
            "row height + gap",
        );
    }

    #[test]
    fn should_keep_anonymous_inline_content_as_a_grid_item() {
        // Inline children become anonymous grid items (the CSS
        // anonymous-item rule) instead of disappearing.
        let result = layout_html(
            "<body><style>.g { display: grid; grid-template-columns: 1fr 1fr }</style>\n\
             <div class=\"g\"><span>AB</span><div>C</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        let items = grid_items(grid);
        assert_eq!(items.len(), 2);
        assert_close(items[0].border_box.width, 320.0, "the track fill");
        assert_close(items[1].border_box.x, 320.0, "the second column");
        assert_close(items[1].border_box.width, 320.0, "the track fill");
    }

    #[test]
    fn should_stack_a_templateless_grid_in_one_implicit_column() {
        // No `grid-template-columns`: a single implicit column fills the
        // content width and the items stack one per row (recorded v0).
        let result = layout_html(
            "<body><style>.g { display: grid }</style>\n\
             <div class=\"g\"><div>A</div><div>B</div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        let items = grid_items(grid);
        assert_eq!(items.len(), 2);
        for item in &items {
            assert_close(item.border_box.width, 640.0, "the implicit column fills");
        }
        assert_close(items[0].border_box.y, 0.0, "the first row");
        assert_close(items[1].border_box.y, line_height(16.0), "stacked rows");
    }

    #[test]
    fn should_fail_closed_on_an_empty_grid() {
        // An empty grid container lays out no children and advances
        // nothing (the D34 fail-closed posture).
        let result = layout_html(
            "<body><style>.g { display: grid; grid-template-columns: 1fr 1fr }</style>\n\
             <div class=\"g\"></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(grid) = &result.root.children[0] else {
            panic!("expected the grid");
        };
        assert!(grid.children.is_empty());
        assert_close(grid.border_box.height, 0.0, "no content, no height");
    }

    // ---- Table layout v0 (leg 43, D51) ----

    /// The table box's laid children as row boxes (panicking otherwise).
    fn table_rows(table: &LaidBox) -> Vec<&LaidBox> {
        table
            .children
            .iter()
            .map(|child| match child {
                LaidChild::Block(row) => row,
                other => panic!("expected row boxes, found {other:?}"),
            })
            .collect()
    }

    /// A row box's laid children as cell boxes (panicking otherwise).
    fn row_cells(row: &LaidBox) -> Vec<&LaidBox> {
        row.children
            .iter()
            .map(|child| match child {
                LaidChild::Block(cell) => cell,
                other => panic!("expected cell boxes, found {other:?}"),
            })
            .collect()
    }

    #[test]
    fn should_lay_out_table_cells_in_equal_columns() {
        let result = layout_html(
            "<body><table><tr><td>A</td><td>B</td></tr>\
             <tr><td>C</td><td>D</td></tr></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table as the root's block child");
        };
        // Auto width fills the viewport; two equal columns of 320.
        assert_close(table.border_box.x, 0.0, "the table at the origin");
        assert_close(table.border_box.width, 640.0, "auto width fills");
        assert_close(table.border_box.height, 32.0, "two 16 px rows");
        let rows = table_rows(table);
        assert_eq!(rows.len(), 2, "two row strips");
        assert_close(rows[0].border_box.y, 0.0, "row 1 at the top");
        assert_close(rows[0].border_box.height, 16.0, "one text line");
        assert_close(rows[1].border_box.y, 16.0, "row 2 stacks below");
        let cells_0 = row_cells(rows[0]);
        assert_eq!(cells_0.len(), 2);
        assert_close(cells_0[0].border_box.x, 0.0, "cell (0,0) at column 0");
        assert_close(cells_0[0].border_box.width, 320.0, "column width");
        assert_close(cells_0[1].border_box.x, 320.0, "cell (0,1) at column 1");
        assert_close(cells_0[1].border_box.width, 320.0, "column width");
        let cells_1 = row_cells(rows[1]);
        assert_close(cells_1[0].border_box.x, 0.0, "cell (1,0) at column 0");
        assert_close(cells_1[1].border_box.x, 320.0, "cell (1,1) at column 1");
        assert_close(result.height_px, 32.0, "the document fits the table");
    }

    #[test]
    fn should_size_cell_content_by_column_minus_chrome() {
        // A fixed-width table splits its content width into equal columns;
        // a cell's border box spans its column, and its content width is
        // the column minus the cell's horizontal padding + border.
        let result = layout_html(
            "<body><style>table { width: 400px }\n\
             td { padding: 10px; border: 1px solid #000 }</style>\n\
             <table><tr><td>A</td><td>B</td></tr></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table as the root's block child");
        };
        assert_close(table.border_box.width, 400.0, "the fixed content width");
        let rows = table_rows(table);
        let cells = row_cells(rows[0]);
        assert_close(cells[0].border_box.x, 0.0, "cell 1 at the content left");
        assert_close(cells[0].border_box.width, 200.0, "column width");
        assert_close(cells[1].border_box.x, 200.0, "cell 2 at column 1");
        // Chrome: padding 10 + border 1 per side = 22 horizontal.
        let content_x = cells[0].border_box.x + 1.0 + 10.0;
        let LaidChild::Inline(inline) = &cells[0].children[0] else {
            panic!("expected the cell's inline content");
        };
        assert_close(inline.left, content_x, "the content starts inside chrome");
        let fragment = &inline.segments[0].runs[0].fragments[0];
        assert_close(fragment.x, content_x, "the A ink at the content left");
        assert_close(
            cells[0].border_box.height,
            16.0 + 20.0 + 2.0,
            "line + padding + border",
        );
    }

    #[test]
    fn should_lay_out_the_caption_first_and_expand_row_groups() {
        // The table.html shape: a caption block above the rows, and
        // thead/tbody row groups expanding to their row strips.
        let result = layout_html(
            "<body><table><caption>C</caption>\n\
             <thead><tr><th>A</th><th>B</th></tr></thead>\n\
             <tbody><tr><td>C</td><td>D</td></tr></tbody></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table as the root's block child");
        };
        let children = table_rows(table);
        // Caption first (a generic block), then the two row strips.
        assert_eq!(children.len(), 3, "caption + thead row + tbody row");
        assert_close(children[0].border_box.y, 0.0, "the caption on top");
        assert_close(children[0].border_box.height, 16.0, "one caption line");
        assert_close(children[1].border_box.y, 16.0, "the thead row below");
        assert_close(children[2].border_box.y, 32.0, "the tbody row below");
        assert_close(table.border_box.height, 48.0, "caption + two rows");
        // The row groups leave the tree: the rows carry the cells.
        let cells = row_cells(children[1]);
        assert_eq!(cells.len(), 2);
        assert_close(cells[0].border_box.x, 0.0, "column 0");
        assert_close(cells[1].border_box.x, 320.0, "column 1");
    }

    #[test]
    fn should_degrade_when_a_table_has_no_cells() {
        // Fail closed, never panic: an empty table and a cell-less row
        // lay out at zero height (the row's strip is empty).
        let result =
            layout_html("<body><table></table></body>", 640.0).expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table as the root's block child");
        };
        assert!(table.children.is_empty(), "no rows, no strays");
        assert_close(table.border_box.height, 0.0, "zero height");

        let result = layout_html(
            "<body><table><tr></tr><tr><td>A</td></tr></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table as the root's block child");
        };
        let rows = table_rows(table);
        assert_eq!(rows.len(), 2);
        assert_close(rows[0].border_box.height, 0.0, "the empty strip");
        assert_close(
            rows[1].border_box.y,
            0.0,
            "the cell-less row takes no space",
        );
        assert_close(rows[1].border_box.height, 16.0, "one cell, one column");
        let cells = row_cells(rows[1]);
        assert_close(cells[0].border_box.width, 640.0, "one column fills");
    }

    #[test]
    fn should_lay_out_a_nested_table_inside_a_cell() {
        let result = layout_html(
            "<body><table><tr><td>\n\
             <table><tr><td>A</td><td>B</td></tr></table>\n\
             </td><td>C</td></tr></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(outer) = &result.root.children[0] else {
            panic!("expected the outer table");
        };
        let outer_cells = row_cells(table_rows(outer)[0]);
        assert_eq!(outer_cells.len(), 2);
        // The inner table lays out inside cell (0,0)'s content box: its
        // columns split the cell's 320 px width.
        let LaidChild::Block(inner) = &outer_cells[0].children[0] else {
            panic!("expected the inner table inside the cell");
        };
        assert_close(inner.border_box.x, 0.0, "the inner table at the cell left");
        assert_close(inner.border_box.width, 320.0, "the cell's content width");
        let inner_cells = row_cells(table_rows(inner)[0]);
        assert_close(inner_cells[0].border_box.width, 160.0, "half the cell");
        assert_close(inner_cells[1].border_box.x, 160.0, "column 1");
        assert_close(outer_cells[1].border_box.x, 320.0, "the outer column 1");
    }

    #[test]
    fn should_run_the_table_algorithm_for_a_css_display_table() {
        // The algorithm keys off the display role, not the tag: a div
        // declared as a table runs the same flow.
        let result = layout_html(
            "<body><style>div { display: table }\n\
             .r { display: table-row }\n\
             .c { display: table-cell }</style>\n\
             <div><div class=\"r\"><div class=\"c\">A</div>\n\
             <div class=\"c\">B</div></div></div></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the display:table div");
        };
        let rows = table_rows(table);
        assert_eq!(rows.len(), 1);
        let cells = row_cells(rows[0]);
        assert_eq!(cells.len(), 2);
        assert_close(cells[0].border_box.width, 320.0, "equal columns");
        assert_close(cells[1].border_box.x, 320.0, "column 1");
    }

    #[test]
    fn should_lay_out_row_stray_content_below_the_cells() {
        // A row's non-cell children lay out below the cell strip (the
        // v0 total path for the invalid shape — no content is dropped).
        let result = layout_html(
            "<body><table><tr><td>A</td><div>B</div>stray</tr></table></body>",
            640.0,
        )
        .expect("layout must not fail");
        let LaidChild::Block(table) = &result.root.children[0] else {
            panic!("expected the table");
        };
        let rows = table_rows(table);
        assert_eq!(rows.len(), 1);
        // The cell strip, then the stray block, then the stray inline.
        assert_eq!(rows[0].children.len(), 3);
        let LaidChild::Block(cell) = &rows[0].children[0] else {
            panic!("expected the cell first");
        };
        assert_close(cell.border_box.height, 16.0, "the cell strip");
        assert_close(rows[0].border_box.height, 48.0, "strip + block + inline");
        match &rows[0].children[1] {
            LaidChild::Block(div) => {
                assert_close(div.border_box.y, 16.0, "below the strip");
            }
            other => panic!("expected the stray block, found {other:?}"),
        }
        match &rows[0].children[2] {
            LaidChild::Inline(inline) => {
                let baseline = inline.segments[0].lines[0].baseline_y;
                assert_close(baseline, 32.0 + 12.8, "the stray line's baseline");
            }
            other => panic!("expected the stray inline, found {other:?}"),
        }
    }

    // ---- Positioning v0 (leg 46, D54) ----

    /// The first block child's laid box (panicking otherwise).
    fn block_of(result: &LayoutResult, index: usize) -> &LaidBox {
        match &result.root.children[index] {
            LaidChild::Block(block) => block,
            other => panic!("expected a block child, found {other:?}"),
        }
    }

    #[test]
    fn should_shift_a_relative_box_without_affecting_siblings() {
        let result = layout_html(
            "<body><style>.r { position: relative; left: 20px; top: 10px; \
             width: 100px } .s { width: 50px }</style>\
             <div class=\"r\">A</div><div class=\"s\">B</div></body>",
            640.0,
        )
        .unwrap();
        let relative = block_of(&result, 0);
        assert_close(relative.border_box.x, 20.0, "left offsets the border box");
        assert_close(relative.border_box.y, 10.0, "top offsets the border box");
        assert_close(relative.border_box.width, 100.0, "width unchanged");
        assert_close(relative.border_box.height, 16.0, "one text line");
        // The shift moves the content too (children flow from the shifted
        // origin).
        let LaidChild::Inline(inline) = &relative.children[0] else {
            panic!("expected the relative box's inline content");
        };
        assert_close(inline.left, 20.0, "content shifts with the box");
        // The sibling flows past the unshifted margin box: the cursor
        // never sees the offset.
        let sibling = block_of(&result, 1);
        assert_close(sibling.border_box.x, 0.0, "the sibling stays in flow");
        assert_close(sibling.border_box.y, 16.0, "the cursor ignores the shift");
    }

    #[test]
    fn should_shift_a_relative_box_by_right_and_bottom_and_let_left_win() {
        let result = layout_html(
            "<body><style>.r { position: relative; right: 15px; bottom: 5px } \
             .l { position: relative; left: 30px; right: 7px }</style>\
             <div class=\"r\">A</div><div class=\"l\">B</div></body>",
            640.0,
        )
        .unwrap();
        let right_bottom = block_of(&result, 0);
        assert_close(right_bottom.border_box.x, -15.0, "right shifts negatively");
        assert_close(right_bottom.border_box.y, -5.0, "bottom shifts negatively");
        // LTR: left wins when both are declared.
        let left_wins = block_of(&result, 1);
        assert_close(left_wins.border_box.x, 30.0, "left wins over right");
        assert_close(left_wins.border_box.y, 16.0, "no vertical offset");
    }

    #[test]
    fn should_position_an_absolute_box_against_the_initial_containing_block() {
        let result = layout_html(
            "<body><style>.a { position: absolute; top: 20px; left: 30px; \
             width: 50px; height: 40px } .n { width: 10px }</style>\
             <div class=\"a\">A</div><div class=\"n\">B</div></body>",
            640.0,
        )
        .unwrap();
        let absolute = block_of(&result, 0);
        assert_close(absolute.border_box.x, 30.0, "left against the ICB");
        assert_close(absolute.border_box.y, 20.0, "top against the ICB");
        assert_close(absolute.border_box.width, 50.0, "declared width");
        assert_close(absolute.border_box.height, 40.0, "declared height");
        // Out-of-flow: the sibling flows at the origin and the document
        // height ignores the absolute box.
        let sibling = block_of(&result, 1);
        assert_close(
            sibling.border_box.y,
            0.0,
            "the cursor skips the absolute box",
        );
        assert_close(result.height_px, 16.0, "the absolute box adds no height");
    }

    #[test]
    fn should_anchor_an_absolute_box_by_its_right_edge() {
        let result = layout_html(
            "<body><style>.a { position: absolute; right: 10px; top: 0; \
             width: 40px; height: 10px }</style><div class=\"a\">A</div></body>",
            320.0,
        )
        .unwrap();
        let absolute = block_of(&result, 0);
        // x = 320 - right - width = 270.
        assert_close(absolute.border_box.x, 270.0, "the right edge anchors");
        assert_close(absolute.border_box.y, 0.0, "top anchors");
    }

    #[test]
    fn should_stretch_an_absolute_box_between_left_and_right() {
        let result = layout_html(
            "<body><style>.a { position: absolute; left: 10px; right: 20px; \
             top: 5px; height: 10px }</style><div class=\"a\">A</div></body>",
            320.0,
        )
        .unwrap();
        let absolute = block_of(&result, 0);
        // Auto width between two anchors fills: 320 - 10 - 20 = 290.
        assert_close(absolute.border_box.x, 10.0, "left anchors");
        assert_close(absolute.border_box.width, 290.0, "the width stretches");
        assert_close(absolute.border_box.y, 5.0, "top anchors");
    }

    #[test]
    fn should_shrink_to_fit_an_absolute_box_with_auto_width() {
        let result = layout_html(
            "<body><style>.a { position: absolute; left: 4px; top: 0 }</style>\
             <div class=\"a\">ABC</div></body>",
            640.0,
        )
        .unwrap();
        let absolute = block_of(&result, 0);
        // Shrink-to-fit (the max-content approximation): "ABC" measures
        // 8.0 + 9.6 + 11.2 = 28.8 px at 16 px (the D39 font facts).
        assert_close(absolute.border_box.x, 4.0, "left anchors");
        assert_close(absolute.border_box.width, 28.8, "max-content width");
        assert_close(absolute.border_box.height, 16.0, "the text line fits");
    }

    #[test]
    fn should_resolve_an_absolute_box_against_its_positioned_ancestors_padding_box() {
        let result = layout_html(
            "<body><style>.p { position: relative; width: 200px; \
             border: 2px solid; padding: 10px } \
             .a { position: absolute; top: 0; left: 0; width: 30px; height: 20px }</style>\
             <div class=\"p\"><div class=\"a\">A</div></div></body>",
            640.0,
        )
        .unwrap();
        let positioned = block_of(&result, 0);
        assert_close(positioned.border_box.width, 224.0, "200 + 20 + 4");
        assert_close(
            positioned.border_box.height,
            24.0,
            "the absolute child adds no height",
        );
        // The anchor is the ancestor's padding box: the border box at (0,
        // 0) inset by the 2 px border -> (2, 2).
        let absolute = match &positioned.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the absolute child, found {other:?}"),
        };
        assert_close(absolute.border_box.x, 2.0, "the padding-box origin");
        assert_close(absolute.border_box.y, 2.0, "the padding-box origin");
        assert_close(absolute.border_box.width, 30.0, "declared width");
    }

    #[test]
    fn should_bottom_anchor_against_a_definite_height_ancestor() {
        let result = layout_html(
            "<body><style>.p { position: relative; height: 100px } \
             .a { position: absolute; bottom: 10px; left: 0; width: 20px; height: 30px }</style>\
             <div class=\"p\"><div class=\"a\">A</div></div></body>",
            640.0,
        )
        .unwrap();
        let positioned = block_of(&result, 0);
        let absolute = match &positioned.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the absolute child, found {other:?}"),
        };
        // y = 100 - bottom - height = 60.
        assert_close(absolute.border_box.y, 60.0, "bottom against the ancestor");
        assert_close(absolute.border_box.x, 0.0, "left anchors");
    }

    #[test]
    fn should_fall_back_to_static_position_for_bottom_anchoring_with_an_auto_height_ancestor() {
        let result = layout_html(
            "<body><style>.p { position: relative } \
             .f { width: 10px; height: 10px } \
             .a { position: absolute; bottom: 10px; left: 0; width: 20px }</style>\
             <div class=\"p\"><div class=\"f\"></div><div class=\"a\">A</div></div></body>",
            640.0,
        )
        .unwrap();
        let positioned = block_of(&result, 0);
        let absolute = match &positioned.children[1] {
            LaidChild::Block(block) => block,
            other => panic!("expected the absolute child, found {other:?}"),
        };
        // The anchor's auto height is unknown at discovery: bottom falls
        // back to the static position (the recorded v0 fallback) — the
        // cursor after the 10 px sibling.
        assert_close(absolute.border_box.y, 10.0, "the static-position fallback");
        assert_close(absolute.border_box.x, 0.0, "left anchors");
    }

    #[test]
    fn should_treat_fixed_as_absolute_against_the_viewport() {
        let result = layout_html(
            "<body><style>.p { position: relative; padding: 20px } \
             .f { position: fixed; top: 5px; left: 7px; width: 20px; height: 10px }</style>\
             <div class=\"p\"><div class=\"f\">A</div></div></body>",
            640.0,
        )
        .unwrap();
        let positioned = block_of(&result, 0);
        let fixed = match &positioned.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the fixed child, found {other:?}"),
        };
        // Fixed ignores the positioned ancestor: the ICB applies even
        // though the ancestor's padding box starts at (20, 20).
        assert_close(fixed.border_box.x, 7.0, "the viewport applies");
        assert_close(fixed.border_box.y, 5.0, "the viewport applies");
    }

    #[test]
    fn should_lay_out_an_absolute_child_of_a_flex_container_outside_the_row() {
        let result = layout_html(
            "<body><style>.f { display: flex; width: 200px } \
             .i { width: 40px; height: 20px } \
             .a { position: absolute; top: 3px; left: 5px; width: 10px; height: 10px }</style>\
             <div class=\"f\"><div class=\"i\">A</div><div class=\"a\">B</div></div></body>",
            640.0,
        )
        .unwrap();
        let container = block_of(&result, 0);
        // The absolute child is not a flex item: the row holds one 40 px
        // item and the row height is its 20 px.
        assert_eq!(
            container.children.len(),
            2,
            "the item plus the absolute box"
        );
        let item = match &container.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the flex item, found {other:?}"),
        };
        assert_close(item.border_box.width, 40.0, "the item's basis");
        assert_close(container.border_box.height, 20.0, "the row height");
        let absolute = match &container.children[1] {
            LaidChild::Block(block) => block,
            other => panic!("expected the absolute child, found {other:?}"),
        };
        assert_close(absolute.border_box.x, 5.0, "left against the ICB");
        assert_close(absolute.border_box.y, 3.0, "top against the ICB");
    }

    #[test]
    fn should_lay_out_an_absolute_child_of_a_grid_container_outside_the_grid() {
        let result = layout_html(
            "<body><style>.g { display: grid; width: 200px } \
             .i { height: 20px } \
             .a { position: absolute; top: 3px; left: 5px; width: 10px; height: 10px }</style>\
             <div class=\"g\"><div class=\"i\">A</div><div class=\"a\">B</div></div></body>",
            640.0,
        )
        .unwrap();
        let container = block_of(&result, 0);
        // The absolute child is not a grid item: one implicit column
        // holds the single stretched item.
        assert_eq!(
            container.children.len(),
            2,
            "the item plus the absolute box"
        );
        let item = match &container.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the grid item, found {other:?}"),
        };
        assert_close(
            item.border_box.width,
            200.0,
            "the implicit column stretches",
        );
        assert_close(container.border_box.height, 20.0, "the row height");
        let absolute = match &container.children[1] {
            LaidChild::Block(block) => block,
            other => panic!("expected the absolute child, found {other:?}"),
        };
        assert_close(absolute.border_box.x, 5.0, "left against the ICB");
        assert_close(absolute.border_box.y, 3.0, "top against the ICB");
    }

    #[test]
    fn should_carry_the_media_identity_and_default_size_into_the_laid_tree() {
        // The D177 carry-through: the laid tree keeps the media identity
        // and the default video geometry (the paint + hit consumers read
        // both off the laid box).
        let result = layout_html("<body><video src=\"t.wav\"></video></body>", 640.0).unwrap();
        let video = match &result.root.children[0] {
            LaidChild::Block(block) => block,
            other => panic!("expected the video block child, found {other:?}"),
        };
        assert_eq!(
            video.media,
            Some(MediaBox {
                index: 1,
                tag: "video".to_owned(),
                controls: false,
            }),
            "the laid box keeps the media identity"
        );
        assert_close(video.border_box.width, 300.0, "the default video width");
        assert_close(video.border_box.height, 150.0, "the default video height");
        assert_close(
            video.border_box.x,
            0.0,
            "the body flows at the viewport edge",
        );
        assert_close(
            video.border_box.y,
            0.0,
            "the body flows at the viewport edge",
        );
    }
}
