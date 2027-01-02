//! Grid layout v0 (leg 45, D53): the first slice of the grid algorithm.
//!
//! v0 model: a `display: grid` container lays its children out in a
//! row-major auto-flow grid — one item per cell, filling each row's
//! columns left-to-right before wrapping. Every child is a grid item:
//! block children keep their box, and an inline group becomes an
//! anonymous grid item (the CSS anonymous-item rule) carrying the
//! container's inherited text properties but no margin, padding, border,
//! or background. Out-of-flow children (leg 46, D54) are not items: they
//! lay out against their containing block with the container's content
//! origin as the static-position hint (recorded approximation).
//!
//! Column sizing (the `grid-template-columns` subset the fixture suite
//! needs):
//!
//! 1. Each track is a [`Track`]: a px/`%` length (resolved against the
//!    container's content width), an `auto` track (the widest item in the
//!    column's max-content width — the D44/D52 measurement seam), or a
//!    `<number>fr` track.
//! 2. The `fr` tracks split the space left after the fixed and auto
//!    tracks and the gaps, in proportion to their factors (the flex-grow
//!    distribution posture, D52). Negative remainders do **not** shrink
//!    tracks in v0 (items overflow; recorded refinement).
//! 3. An empty track list is one implicit column filling the content
//!    width (recorded v0 posture).
//!
//! Rows are auto-sized: each row's height is its tallest item's
//! margin-box height, and rows stack with the container's `gap` between
//! them (v0 applies the one `gap` length to both axes; row/column gap
//! shorthands are recorded refinements). Items fill their grid area
//! (the stretch posture — an item's own `width` does not override the
//! track in v0; recorded). Items recurse through
//! [`crate::layout::layout_box_at`], so nested blocks, inline text,
//! padding, borders, and backgrounds behave exactly as they do outside a
//! grid container.
//!
//! Recorded v0 refinements: no `grid-template-rows` (rows are auto);
//! no spanning (`grid-column`/`grid-row` unparsed — one cell per item);
//! no alignment (`align-items`/`justify-content`/`place-*`); no
//! named areas or lines; no `auto-fill`/`auto-fit`/`minmax()`; no
//! `grid-auto-flow` (row only); no item margins/widths in track sizing
//! beyond the implicit-column case; `repeat()` caps at
//! [`crate::values::parse_track_list`]'s expansion limit.

use crate::box_tree::{BoxChild, LayoutBox};
use crate::layout::{
    Containing, PositionContext, TextLayout, is_out_of_flow, layout_box, layout_box_at,
    max_content_width, relative_shift, resolve_chrome,
};
use crate::style::{BoxStyle, Display};
use crate::values::{Side, Track};

/// One grid item: either a real box-tree child or an anonymous item built
/// from an inline group (the CSS anonymous-item rule, as for flex items).
enum GridItem<'a> {
    /// A block child of the grid container.
    Box(&'a LayoutBox),
    /// An anonymous item wrapping one inline group. Boxed: the anonymous
    /// `LayoutBox` is much larger than the borrowed variant (the
    /// `large_enum_variant` lint, leg 45).
    Anonymous(Box<LayoutBox>),
}

impl<'a> GridItem<'a> {
    /// The item's box geometry source.
    fn as_box(&'a self) -> &'a LayoutBox {
        match self {
            Self::Box(block) => block,
            Self::Anonymous(block) => block,
        }
    }
}

/// Lays out one `display: grid` box's content as a row-major auto-flow
/// grid of track-sized items (leg 45, D53). Returns the laid children and
/// the advanced cursor.
///
/// Out-of-flow children (leg 46, D54) are not grid items: they lay out
/// against their containing block with the container's content origin as
/// the static-position hint (the recorded v0 approximation).
pub(crate) fn layout_grid_flow(
    container: &LayoutBox,
    containing: &Containing,
    content_x: f32,
    cursor: f32,
    text: &TextLayout<'_>,
    context: &PositionContext<'_>,
) -> Result<(Vec<crate::layout::LaidChild>, f32), crate::layout::LayoutError> {
    let out_of_flow: Vec<&BoxChild> = container
        .children
        .iter()
        .filter(|child| matches!(child, BoxChild::Block(block) if is_out_of_flow(block)))
        .collect();
    let items = collect_grid_items(&container.children, &container.style);
    if items.is_empty() && out_of_flow.is_empty() {
        return Ok((Vec::new(), cursor));
    }

    let gap = container.style.gap.resolve(containing.width).max(0.0);
    let tracks = resolve_track_widths(
        &container.style.grid_template_columns,
        &items,
        containing.width,
        gap,
        text,
    );
    let column_count = tracks.len();

    // Column origins: the running x offsets (track widths + gaps).
    let mut column_x = Vec::with_capacity(column_count);
    let mut x = 0.0;
    for (index, &width) in tracks.iter().enumerate() {
        if index > 0 {
            x += gap;
        }
        column_x.push(x);
        x += width;
    }

    // Row-major auto-flow: one item per cell; rows stack with the gap.
    let mut laid_children = Vec::with_capacity(items.len());
    let mut row_top = cursor;
    let mut row_height: f32 = 0.0;
    let mut column = 0;
    for item in &items {
        if column == column_count {
            // The previous row is full: advance past its height + gap
            // before placing the next item (a trailing gap after the
            // last row never counts).
            row_top += row_height + gap;
            row_height = 0.0;
            column = 0;
        }
        let block = item.as_box();
        let margin_left = block
            .style
            .margin
            .resolve(Side::Left, containing.width)
            .max(0.0);
        let margin_right = block
            .style
            .margin
            .resolve(Side::Right, containing.width)
            .max(0.0);
        let chrome = resolve_chrome(&block.style, containing.width);
        // The item fills its grid area (the stretch posture): the track
        // minus the item's horizontal margins and chrome.
        let content_width =
            (tracks[column] - margin_left - margin_right - chrome.left - chrome.right).max(0.0);
        // A relative item shifts by its offsets (leg 46, D54).
        let (shift_x, shift_y) = relative_shift(&block.style, containing.width);
        let border_x = content_x + column_x[column] + margin_left + shift_x;
        let (laid, margin_box_height) = layout_box_at(
            block,
            Containing::new(containing.width, border_x),
            border_x,
            row_top + shift_y,
            content_width,
            text,
            context,
        )?;
        row_height = row_height.max(margin_box_height);
        laid_children.push(crate::layout::LaidChild::Block(laid));
        column += 1;
    }

    // Out-of-flow children lay out after the grid (leg 46, D54).
    for child in out_of_flow {
        if let BoxChild::Block(block) = child {
            let (laid, _) = layout_box(
                block,
                Containing::new(containing.width, content_x),
                cursor,
                text,
                context,
            )?;
            laid_children.push(crate::layout::LaidChild::Block(laid));
        }
    }

    Ok((laid_children, row_top + row_height))
}

/// Builds the grid items: block children stay themselves; inline groups
/// become anonymous items (the CSS anonymous-item rule, mirroring the
/// flex algorithm's D52 item collection). Out-of-flow block children are
/// not items (leg 46, D54 — the caller lays them out separately).
fn collect_grid_items<'a>(children: &'a [BoxChild], container: &BoxStyle) -> Vec<GridItem<'a>> {
    children
        .iter()
        .filter_map(|child| match child {
            BoxChild::Block(block) if is_out_of_flow(block) => None,
            BoxChild::Block(block) => Some(GridItem::Box(block)),
            BoxChild::Inline(segments) => Some(GridItem::Anonymous(Box::new(LayoutBox {
                // The anonymous item carries the container's inherited
                // text properties but none of its box chrome.
                style: BoxStyle {
                    display: Display::Block,
                    color: container.color,
                    font_size_px: container.font_size_px,
                    font_weight: container.font_weight,
                    font_family: container.font_family.clone(),
                    ..BoxStyle::default()
                },
                children: vec![BoxChild::Inline(segments.clone())],
                media: None,
            }))),
        })
        .collect()
}

/// Resolves the column track widths in px (leg 45, D53): fixed tracks
/// resolve directly, `auto` tracks take their column's widest item
/// max-content width, and `fr` tracks split the remaining space by factor.
/// An empty track list is one implicit column filling the content width.
fn resolve_track_widths(
    template: &[Track],
    items: &[GridItem<'_>],
    containing_width: f32,
    gap: f32,
    text: &TextLayout<'_>,
) -> Vec<f32> {
    if template.is_empty() {
        return vec![containing_width.max(0.0)];
    }
    let column_count = template.len();
    let total_gap = gap * column_count.saturating_sub(1) as f32;

    // Assign items row-major so each column knows its items' sizes.
    let mut auto_widest = vec![0.0f32; column_count];
    for (index, item) in items.iter().enumerate() {
        let column = index % column_count;
        let outer = outer_max_content_width(item.as_box(), containing_width, text);
        auto_widest[column] = auto_widest[column].max(outer);
    }

    let mut fixed_total = 0.0;
    let mut fr_total = 0.0;
    let mut widths: Vec<f32> = Vec::with_capacity(column_count);
    for (column, track) in template.iter().enumerate() {
        let width = match *track {
            Track::Px(value) => value.max(0.0),
            Track::Percent(percent) => (percent / 100.0 * containing_width).max(0.0),
            Track::Auto => auto_widest[column],
            Track::Fr(factor) => {
                fr_total += factor;
                0.0 // distributed below
            }
        };
        if !matches!(track, Track::Fr(_)) {
            fixed_total += width;
        }
        widths.push(width);
    }

    // The fr tracks split the remaining space by factor; a negative
    // remainder leaves them at 0 (v0 does not shrink — recorded).
    let remaining = containing_width - fixed_total - total_gap;
    if remaining > 0.0 && fr_total > 0.0 {
        for (column, track) in template.iter().enumerate() {
            if let Track::Fr(factor) = *track {
                widths[column] = remaining * factor / fr_total;
            }
        }
    }
    widths
}

/// One item's outer max-content width: its measured content width plus
/// its horizontal margins and chrome (the auto-track sizing basis).
fn outer_max_content_width(item: &LayoutBox, containing_width: f32, text: &TextLayout<'_>) -> f32 {
    let chrome = resolve_chrome(&item.style, containing_width);
    let margin_left = item
        .style
        .margin
        .resolve(Side::Left, containing_width)
        .max(0.0);
    let margin_right = item
        .style
        .margin
        .resolve(Side::Right, containing_width)
        .max(0.0);
    max_content_width(item, containing_width, text)
        + chrome.left
        + chrome.right
        + margin_left
        + margin_right
}
