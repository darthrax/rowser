//! Flex layout v0 (leg 44, D52): the first slice of the flex algorithm.
//!
//! v0 model: a `display: flex` container lays its children out in one
//! horizontal row (the initial `flex-direction: row`). Every child is a
//! flex item — block children keep their box, and an inline group becomes
//! an anonymous flex item (the CSS anonymous-flex-item rule) carrying the
//! container's inherited text properties but no margin, padding, border, or
//! background. Out-of-flow children (leg 46, D54) are not items: they lay
//! out against their containing block with the container's content origin
//! as the static-position hint (recorded approximation).
//!
//! Main-size algorithm (the `flex: <number>` / `gap` subset the fixture
//! suite needs):
//!
//! 1. Each item's **flex basis** is its `flex-basis` when declared, else
//!    its `width`, else its measured max-content width.
//! 2. Each item's **outer base size** is its horizontal margins +
//!    horizontal chrome + flex basis.
//! 3. The container's free space is its content width minus the total gap
//!    space minus every item's outer base size. Positive free space is
//!    distributed to items in proportion to their `flex-grow` factors.
//!    Negative free space does **not** shrink items in v0 (they overflow;
//!    recorded refinement).
//! 4. Items are placed left-to-right at the content origin, separated by
//!    the container's `gap`; the row's height is the tallest item's
//!    margin-box height (no `align-items: stretch` in v0 — recorded).
//!
//! Everything else about the flex box is ordinary block layout: the item
//! recurses through [`crate::layout::layout_box_at`], so nested blocks,
//! inline text, padding, borders, and backgrounds behave exactly as they
//! do outside a flex container.

use crate::box_tree::{BoxChild, LayoutBox};
use crate::layout::{
    Containing, PositionContext, TextLayout, is_out_of_flow, layout_box, layout_box_at,
    max_content_width, relative_shift, resolve_chrome,
};
use crate::style::{BoxStyle, Display};
use crate::values::{Length, Side};

/// One flex item: either a real box-tree child or an anonymous item built
/// from an inline group.
enum FlexItem<'a> {
    /// A block child of the flex container.
    Box(&'a LayoutBox),
    /// An anonymous item wrapping one inline group (leg 44, D52). Boxed:
    /// the anonymous `LayoutBox` is much larger than the borrowed variant
    /// (the `large_enum_variant` lint, leg 45).
    Anonymous(Box<LayoutBox>),
}

impl<'a> FlexItem<'a> {
    /// The item's box geometry source.
    fn as_box(&'a self) -> &'a LayoutBox {
        match self {
            Self::Box(block) => block,
            Self::Anonymous(block) => block,
        }
    }
}

/// Lays out one `display: flex` box's content as a horizontal row of items
/// (leg 44, D52). Returns the laid children and the advanced cursor.
///
/// Out-of-flow children (leg 46, D54) are not flex items: they lay out
/// against their containing block with the container's content origin as
/// the static-position hint (the recorded v0 approximation).
pub(crate) fn layout_flex_flow(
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
    let items = collect_flex_items(&container.children, &container.style);
    if items.is_empty() && out_of_flow.is_empty() {
        return Ok((Vec::new(), cursor));
    }

    let gap = container.style.gap.resolve(containing.width).max(0.0);
    let total_gap = gap * (items.len().saturating_sub(1)) as f32;

    // 1–2. Base sizes: every item's outer base size (margins + chrome +
    // flex basis). Percentages resolve against the container's content
    // width — the containing block for a flex item's chrome.
    let mut bases = Vec::with_capacity(items.len());
    for item in &items {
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
        let basis = flex_basis_content_width(block, containing.width, text);
        bases.push(FlexItemBase {
            margin_left,
            margin_right,
            chrome_left: chrome.left,
            chrome_right: chrome.right,
            content: basis,
            grow: block.style.flex_grow.max(0.0),
        });
    }

    let outer_total: f32 = bases
        .iter()
        .map(|base| {
            base.margin_left
                + base.margin_right
                + base.chrome_left
                + base.chrome_right
                + base.content
        })
        .sum();
    let free_space = containing.width - total_gap - outer_total;
    let grow_total: f32 = bases.iter().map(|base| base.grow).sum();

    // 3. Distribute positive free space by flex-grow. Negative free space
    // does not shrink items in v0 (recorded refinement).
    let mut cursor_x = 0.0;
    let mut laid_children = Vec::with_capacity(items.len());
    let mut row_height: f32 = 0.0;
    for (item, base) in items.into_iter().zip(bases) {
        let share = if free_space > 0.0 && grow_total > 0.0 && base.grow > 0.0 {
            free_space * base.grow / grow_total
        } else {
            0.0
        };
        let content_width = (base.content + share).max(0.0);
        // A relative item shifts by its offsets (leg 46, D54).
        let (shift_x, shift_y) = relative_shift(&item.as_box().style, containing.width);
        let border_x = content_x + cursor_x + base.margin_left + shift_x;
        let (laid, margin_box_height) = layout_box_at(
            item.as_box(),
            Containing::new(containing.width, border_x),
            border_x,
            cursor + shift_y,
            content_width,
            text,
            context,
        )?;
        cursor_x += base.margin_left
            + base.chrome_left
            + base.chrome_right
            + content_width
            + base.margin_right
            + gap;
        row_height = row_height.max(margin_box_height);
        laid_children.push(crate::layout::LaidChild::Block(laid));
    }

    // Out-of-flow children lay out after the row (leg 46, D54).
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

    Ok((laid_children, cursor + row_height))
}

/// One item's resolved base geometry before free-space distribution.
struct FlexItemBase {
    margin_left: f32,
    margin_right: f32,
    chrome_left: f32,
    chrome_right: f32,
    content: f32,
    grow: f32,
}

/// Builds the flex items: block children stay themselves; inline groups
/// become anonymous items (leg 44, D52). Out-of-flow block children are
/// not items (leg 46, D54 — the caller lays them out separately).
fn collect_flex_items<'a>(children: &'a [BoxChild], container: &BoxStyle) -> Vec<FlexItem<'a>> {
    children
        .iter()
        .filter_map(|child| match child {
            BoxChild::Block(block) if is_out_of_flow(block) => None,
            BoxChild::Block(block) => Some(FlexItem::Box(block)),
            BoxChild::Inline(segments) => Some(FlexItem::Anonymous(Box::new(LayoutBox {
                // The anonymous item carries the container's inherited
                // text properties but none of its box chrome (the CSS
                // anonymous-box rule).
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

/// Resolves one item's flex basis to a content width: `flex-basis` when
/// declared, else `width`, else the measured max-content width.
fn flex_basis_content_width(item: &LayoutBox, containing_width: f32, text: &TextLayout<'_>) -> f32 {
    let basis = match item.style.flex_basis {
        Length::Auto => item.style.width,
        length => length,
    };
    match basis {
        Length::Px(value) => value.max(0.0),
        Length::Percent(percent) => (percent / 100.0 * containing_width).max(0.0),
        Length::Auto => max_content_width(item, containing_width, text),
    }
}
