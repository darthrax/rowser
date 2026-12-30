//! Flex layout v0 (leg 44, D52): the first slice of the flex algorithm.
//!
//! v0 model: a `display: flex` container lays its children out in one
//! horizontal row (the initial `flex-direction: row`). Every child is a
//! flex item — block children keep their box, and an inline group becomes
//! an anonymous flex item (the CSS anonymous-flex-item rule) carrying the
//! container's inherited text properties but no margin, padding, border, or
//! background.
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

use rowser_text::{TextDirection, layout_lines};

use crate::box_tree::{BoxChild, LayoutBox};
use crate::layout::{Containing, TextLayout, layout_box_at, resolve_chrome};
use crate::style::{BoxStyle, Display};
use crate::values::{Length, Side};

/// One flex item: either a real box-tree child or an anonymous item built
/// from an inline group.
enum FlexItem<'a> {
    /// A block child of the flex container.
    Box(&'a LayoutBox),
    /// An anonymous item wrapping one inline group (leg 44, D52).
    Anonymous(LayoutBox),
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
pub(crate) fn layout_flex_flow(
    container: &LayoutBox,
    containing: &Containing,
    content_x: f32,
    cursor: f32,
    text: &TextLayout<'_>,
) -> Result<(Vec<crate::layout::LaidChild>, f32), crate::layout::LayoutError> {
    let items = collect_flex_items(&container.children, &container.style);
    if items.is_empty() {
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
        let border_x = content_x + cursor_x + base.margin_left;
        let (laid, margin_box_height) = layout_box_at(
            item.as_box(),
            Containing::new(containing.width, border_x),
            border_x,
            cursor,
            content_width,
            text,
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
/// become anonymous items (leg 44, D52).
fn collect_flex_items<'a>(children: &'a [BoxChild], container: &BoxStyle) -> Vec<FlexItem<'a>> {
    children
        .iter()
        .map(|child| match child {
            BoxChild::Block(block) => FlexItem::Box(block),
            BoxChild::Inline(segments) => FlexItem::Anonymous(LayoutBox {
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
            }),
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

/// Measures an item's max-content width (leg 44, D52): the widest line of
/// its inline content, or the widest nested block's outer max-content
/// width. The measurement shapes at an infinite line width, so wrapping
/// never hides a wider line. Empty content measures 0.
fn max_content_width(item: &LayoutBox, containing_width: f32, text: &TextLayout<'_>) -> f32 {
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
