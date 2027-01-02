//! Box, inline, flex, grid, and table layout: Phase 2's layout engine, all
//! Tier C (our code, docs/decisions.md D2; plan §2 crate table: "box/
//! inline/flex/grid/table layout, fragmentation").
//!
//! v0 slice (leg 15, D34): [`layout`] turns a [`rowser_dom`] document plus a
//! [`rowser_css`] stylesheet into positioned geometry — the first stage of
//! display-list production from real content. The pipeline is
//! [`box_tree::build`] (DOM + cascade → box tree: tag-default display, v0
//! inheritance, styled inline runs with interaction identity (D39), `<br>`
//! segments, `display: none`
//! pruning, whitespace normalization) followed by [`layout::layout`] (CSS
//! box model, block-in-block static flow, `width: auto` fill, auto height
//! fitting content, and inline text flowed through [`rowser_text::
//! layout_lines`, D31). Typed declaration values land here (D33 keeps
//! them raw): [`values`] parses lengths, colors, box-side shorthands, and
//! the `border` shorthand.
//!
//! Deliberate v0 limits (refinements, not gaps): no margin collapsing, no
//! floats/fragmentation, percentage heights
//! behave as `auto`, text-align is start-only, and the text seam uses one
//! fixed font (family matching and per-face font data land at display-list
//! glue time). Tables lay out at leg 43 (D51): rows as horizontal cell
//! strips with equal columns (no spanning, no content-based auto widths —
//! recorded refinements). Flex lays out at leg 44 (D52): one horizontal row
//! with `flex-grow` distribution, `gap`, and anonymous inline items (no
//! shrink/column direction/alignment — recorded refinements). Grid lays out
//! at leg 45 (D53): row-major auto-flow over `grid-template-columns` tracks
//! (px/%/fr/auto + `repeat()`), auto-sized rows, anonymous inline items (no
//! rows template/spanning/alignment — recorded refinements). Positioning
//! lands at leg 46 (D54): `position: relative` offsets, `absolute`/`fixed`
//! against the nearest positioned ancestor's padding box or the initial
//! containing block (§10.3.7/§10.6.4 subset — recorded refinements). The
//! byte-compared screenshot reference (D24) is
//! untouched: `--screenshot` still renders the placeholder sample, while
//! the windowed entry presents real content by default (D50).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 2).

mod box_tree;
mod flex;
mod grid;
mod layout;
mod style;
mod values;

pub use box_tree::{
    BoxChild, FormFacts, InlineRun, InlineSegment, LayoutBox, MediaBox, RunIdentity, build,
    set_run_text,
};
pub use layout::{
    LaidBox, LaidChild, LaidInline, LaidLine, LaidRun, LaidSegment, LayoutError, LayoutResult,
    RectF, TextContext, layout, layout_tree,
};
pub use style::{BoxStyle, Display, FontWeight, Position, compute_style, default_display};
pub use values::{
    BorderStyle, FlexShorthand, Length, Side, Sides, Track, parse_border_shorthand, parse_color,
    parse_flex_shorthand, parse_length, parse_side_list, parse_track, parse_track_list,
};

/// Lays out an HTML string end to end: parse ([`rowser_dom`]), extract and
/// parse the stylesheet ([`rowser_css::stylesheet_from_document`]), build
/// the box tree, and run block layout.
///
/// The convenience entry point used by tests and (later) the app glue; the
/// crate API also exposes each stage separately.
///
/// # Examples
///
/// ```
/// const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
/// let result = rowser_layout::layout_html(
///     "<body><style>div { width: 100px; margin: 20px }</style><div>hi</div></body>",
///     640.0,
///     &rowser_layout::TextContext { font_data: FONT, face_index: 0 },
/// )
/// .unwrap();
/// assert_eq!(result.root.border_box.width, 640.0, "auto width fills the viewport");
/// let rowser_layout::LaidChild::Block(div) = &result.root.children[0] else {
///     panic!("expected a block child");
/// };
/// assert_eq!(div.border_box.x, 20.0, "margin-left offsets the border box");
/// assert_eq!(div.border_box.width, 100.0, "width is the content width");
/// ```
#[must_use = "the laid-out tree is the point of the call"]
pub fn layout_html(
    html: &str,
    viewport_width: f32,
    text: &TextContext<'_>,
) -> Result<LayoutResult, LayoutError> {
    let document = rowser_dom::parse(html);
    let sheet = rowser_css::stylesheet_from_document(&document);
    layout(&document, &sheet, viewport_width, text)
}
