//! Boundary tests: the layout engine over the committed site-smoke
//! fixtures (Phase 2, leg 15; docs/decisions.md D34). Fixtures are embedded
//! at compile time (`include_str!`) and text runs through the committed
//! deterministic fixture font (`include_bytes!`, D28's hermetic policy): no
//! runtime IO, host-independent, and the assertions pin box-model geometry
//! over *real* fixture pages — the first time real content reaches layout.
//!
//! `layout-flex.html` is pinned for its v0 behavior only: `display: flex`
//! is recognized, and its items stack as block boxes until the flex
//! algorithm lands (D34). `form.html`, `links.html`, `lists.html`, and
//! `image.html` are not pinned yet (recorded in the baton); `table.html`
//! joined the pinned set at leg 43 (D51: the table layout algorithm).

use rowser_css::stylesheet_from_document;
use rowser_dom::parse;
use rowser_layout::{
    Display, FontWeight, LaidBox, LaidChild, LaidLine, LayoutResult, Length, RectF, TextContext,
    layout,
};
use rowser_render::Color;
use rowser_text::font_metrics;

/// The fixture suite directory (compile-time embed).
macro_rules! fixture {
    ($name:expr) => {
        include_str!(concat!("../../../fixtures/site-smoke/", $name, ".html"))
    };
}

/// The committed deterministic fixture font (D28 test-font policy).
const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");

/// The app's fixed canvas width (D24/D26): the layout viewport these pages
/// render at.
const VIEWPORT_WIDTH: f32 = 640.0;

/// Lays out a fixture through the full pipeline: parse → stylesheet → box
/// tree → block layout.
fn layout_fixture(html: &str) -> LayoutResult {
    let document = parse(html);
    let sheet = stylesheet_from_document(&document);
    layout(
        &document,
        &sheet,
        VIEWPORT_WIDTH,
        &TextContext {
            font_data: FONT,
            face_index: 0,
        },
    )
    .expect("the fixture font is valid; layout must not fail")
}

/// The fixture font's line height at `size_px` (D30/D31 conversion).
fn line_height(size_px: f32) -> f32 {
    let metrics = font_metrics(FONT, 0).unwrap();
    (metrics.height() + metrics.line_gap) * size_px / metrics.units_per_em
}

/// A laid box's children as block boxes (panicking on inline content —
/// fixtures pin structure first).
fn block_children(laid: &LaidBox) -> Vec<&LaidBox> {
    laid.children
        .iter()
        .map(|child| match child {
            LaidChild::Block(block) => block,
            other => panic!("expected a block child, found {other:?}"),
        })
        .collect()
}

/// The first inline child's line boxes across its segments (D39).
fn inline_lines(laid: &LaidBox) -> Vec<&LaidLine> {
    match &laid.children[0] {
        LaidChild::Inline(inline) => inline
            .segments
            .iter()
            .flat_map(|segment| segment.lines.iter())
            .collect(),
        other => panic!("expected inline content, found {other:?}"),
    }
}

#[test]
fn styles_fixture_should_lay_out_the_css_box_model() {
    let result = layout_fixture(fixture!("styles"));
    // body { margin: 0 } fills the viewport at the origin.
    assert_eq!(result.root.border_box.x, 0.0);
    assert_eq!(result.root.border_box.y, 0.0);
    assert_eq!(result.root.border_box.width, VIEWPORT_WIDTH);

    // h1, .box div, .highlight p — the whitespace between them normalizes
    // away (D34).
    let children = block_children(&result.root);
    assert_eq!(children.len(), 3);
    let (h1, styled_box, highlight) = (&children[0], &children[1], &children[2]);

    // h1: default block, full width, one line of 16 px text.
    assert_eq!(h1.border_box.x, 0.0);
    assert_eq!(h1.border_box.y, 0.0);
    assert_eq!(h1.border_box.width, VIEWPORT_WIDTH);
    let h1_lines = inline_lines(h1).len();
    assert!(h1_lines >= 1);
    assert_eq!(h1.border_box.height, h1_lines as f32 * line_height(16.0));

    // .box: width 200 + padding 10×2 + border 2×2 = 224 border-box,
    // margin 20 all around.
    assert_eq!(styled_box.style.width, Length::Px(200.0));
    assert_eq!(
        styled_box.style.background,
        Color::new(0xee, 0xee, 0xff, 255)
    );
    assert_eq!(
        styled_box.style.border_color,
        Color::new(0x33, 0x33, 0x33, 255)
    );
    assert_eq!(
        styled_box.border_box.x, 20.0,
        "margin-left offsets the border box"
    );
    assert_eq!(
        styled_box.border_box.y,
        h1.border_box.y + h1.border_box.height + 20.0,
        "h1's bottom + the box's margin-top (no collapsing, D34)"
    );
    assert_eq!(styled_box.border_box.width, 224.0);
    let box_lines = inline_lines(styled_box).len();
    assert!(box_lines >= 1, "the box's paragraph wraps inside 200 px");
    assert_eq!(
        styled_box.border_box.height,
        20.0 + 4.0 + box_lines as f32 * line_height(16.0),
        "padding + border + text lines"
    );

    // .highlight p: class color/weight, full width below the box's margin.
    assert_eq!(highlight.style.color, Color::new(0xaa, 0x00, 0x00, 255));
    assert_eq!(highlight.style.font_weight, FontWeight::Bold);
    assert_eq!(highlight.border_box.x, 0.0);
    assert_eq!(
        highlight.border_box.y,
        styled_box.border_box.y + styled_box.border_box.height + 20.0,
        "the box's margin-bottom pushes the paragraph down"
    );
    assert_eq!(highlight.border_box.width, VIEWPORT_WIDTH);

    // The document height ends at the last box's bottom (root margin 0).
    assert_eq!(
        result.height_px,
        highlight.border_box.y + highlight.border_box.height
    );
}

#[test]
fn basic_fixture_should_stack_heading_and_paragraph_at_full_width() {
    let result = layout_fixture(fixture!("basic"));
    let children = block_children(&result.root);
    assert_eq!(children.len(), 2, "h1 and p");
    let (h1, paragraph) = (&children[0], &children[1]);
    // No UA stylesheet in v0 (D34): margins are zero, boxes fill the
    // viewport, and stack directly.
    assert_eq!(
        h1.border_box,
        RectF {
            x: 0.0,
            y: 0.0,
            width: VIEWPORT_WIDTH,
            height: h1.border_box.height,
        }
    );
    assert_eq!(paragraph.border_box.x, 0.0);
    assert_eq!(
        paragraph.border_box.y,
        h1.border_box.y + h1.border_box.height,
        "no margins between them in v0"
    );
    assert_eq!(paragraph.border_box.width, VIEWPORT_WIDTH);
    for laid in [h1, paragraph] {
        let lines = inline_lines(laid).len();
        assert!(lines >= 1);
        assert_eq!(laid.border_box.height, lines as f32 * line_height(16.0));
    }
}

#[test]
fn flex_fixture_should_recognize_flex_and_stack_items_as_blocks_in_v0() {
    let result = layout_fixture(fixture!("layout-flex"));
    let children = block_children(&result.root);
    assert_eq!(children.len(), 2, "h1 and .row");
    let row = &children[1];
    // v0 recognizes `display: flex` but lays it out as a block container;
    // the flex algorithm (grow/gap) lands in a later slice (D34).
    assert_eq!(row.style.display, Display::Flex);
    let items = block_children(row);
    assert_eq!(items.len(), 3, "the three .row > div items");
    let mut previous_bottom = row.border_box.y;
    for item in items {
        // `.row > div { flex: 1; padding: 12px; background: #ddf }` —
        // padding/background apply; `flex: 1` is an unknown property in v0
        // and the item fills the row like a block (auto width).
        assert_eq!(item.style.background, Color::new(0xdd, 0xdd, 0xff, 255));
        assert_eq!(item.border_box.x, 0.0);
        assert_eq!(
            item.border_box.width, VIEWPORT_WIDTH,
            "auto width fills (v0)"
        );
        assert_eq!(
            item.border_box.y, previous_bottom,
            "blocks stack, no flex row yet"
        );
        let lines = inline_lines(item).len();
        assert_eq!(lines, 1, "short item text stays on one line");
        assert_eq!(
            item.border_box.height,
            24.0 + line_height(16.0),
            "padding 12×2 + one line"
        );
        previous_bottom = item.border_box.y + item.border_box.height;
    }
    assert_eq!(row.border_box.height, previous_bottom - row.border_box.y);
}

#[test]
fn empty_fixture_should_lay_out_an_empty_body() {
    let result = layout_fixture(fixture!("empty"));
    assert_eq!(
        result.root.border_box,
        RectF {
            x: 0.0,
            y: 0.0,
            width: VIEWPORT_WIDTH,
            height: 0.0,
        }
    );
    assert!(result.root.children.is_empty());
    assert_eq!(result.height_px, 0.0);
}

#[test]
fn text_rtl_fixture_should_layout_ignoring_direction_in_v0() {
    let result = layout_fixture(fixture!("text-rtl"));
    // v0 has no direction seam: `dir="rtl"` is ignored and everything lays
    // out LTR (recorded refinement, D34); RTL run reordering already works
    // inside rowser-text (D31) once the seam exists.
    let children = block_children(&result.root);
    assert_eq!(children.len(), 4, "h1 and the three paragraphs");
    for paragraph in &children {
        let lines = inline_lines(paragraph).len();
        assert!(lines >= 1, "every paragraph carries at least one line");
        assert_eq!(paragraph.border_box.width, VIEWPORT_WIDTH);
    }
}

#[test]
fn table_fixture_should_lay_out_rows_and_columns_in_v0() {
    // Leg 43 (D51): the table layout algorithm — the caption lays out as a
    // block above the rows, thead/tbody/tfoot expand to their row strips,
    // and the two columns split the 640 px content width equally.
    let result = layout_fixture(fixture!("table"));
    let children = block_children(&result.root);
    assert_eq!(children.len(), 2, "h1 + table");
    let h1 = children[0];
    let table = children[1];
    assert_eq!(h1.border_box.height, line_height(16.0), "the heading line");
    assert_eq!(
        table.border_box,
        RectF {
            x: 0.0,
            y: h1.border_box.height,
            width: VIEWPORT_WIDTH,
            height: 80.0,
        },
        "the table fills the width below the heading"
    );

    // Caption first, then the four rows (thead + 2 tbody + tfoot).
    let parts = block_children(table);
    assert_eq!(parts.len(), 5, "caption + four row strips");
    let caption = parts[0];
    assert_eq!(caption.style.display, Display::TableCaption);
    assert_eq!(
        caption.border_box.y, h1.border_box.height,
        "the caption on top"
    );
    assert_eq!(caption.border_box.height, line_height(16.0));
    for (index, row) in parts[1..].iter().enumerate() {
        assert_eq!(row.style.display, Display::TableRow);
        assert_eq!(
            row.border_box.y,
            h1.border_box.height + line_height(16.0) * (index as f32 + 1.0),
            "the row stacks below the caption and its predecessors"
        );
        assert_eq!(row.border_box.height, line_height(16.0), "one cell line");
        let cells = block_children(row);
        assert_eq!(cells.len(), 2, "two cells per row");
        assert_eq!(cells[0].border_box.x, 0.0, "column 0");
        assert_eq!(cells[0].border_box.width, VIEWPORT_WIDTH / 2.0, "column 0");
        assert_eq!(cells[1].border_box.x, VIEWPORT_WIDTH / 2.0, "column 1");
        assert_eq!(cells[1].border_box.width, VIEWPORT_WIDTH / 2.0, "column 1");
    }
    assert_eq!(
        result.height_px,
        h1.border_box.height + 80.0,
        "the document fits"
    );
}
