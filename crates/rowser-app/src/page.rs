//! Display-list production: laid-out geometry ([rowser-layout]) becomes paint
//! ops ([rowse_render]) — the glue between Phase 2 layout and the Phase 1
//! paint pipeline (leg 16, docs/decisions.md D35).
//!
//! Paint order is document order, back-to-front: a white [`PaintOp::Clear`]
//! (the v0 canvas default — the UA stylesheet is a recorded refinement),
//! then per [`LaidBox`] in tree order its background fill over the border
//! box, its solid-border strips, then its children (blocks recurse; inline
//! groups blit glyphs). Glyph blits follow the D29/D30 contract: the
//! destination is `floor(group_left + pen + raster_offset)` on x and
//! `floor(baseline + raster_offset)` on y; empty bitmaps (spaces, `.notdef`)
//! paint nothing and are skipped.
//!
//! Rectangles pixel-snap by flooring each edge against the layout's float
//! geometry (D23's integer paint model): a rect covers every pixel its
//! float edges touch, so backgrounds never leave sub-pixel seams.
//!
//! The font is whatever [`TextContext`] carries — the app supplies the
//! committed fixture font (D28's hermetic policy) so rendering stays
//! machine-independent (D24/D30); real-face matching via
//! [`rowse_text::FontSystem`] is a recorded refinement.

use std::collections::BTreeMap;
use std::fmt;

use rowser_layout::{
    BorderStyle, BoxStyle, LaidBox, LaidChild, LaidRun, LayoutResult, Length, RectF, Side,
    TextContext,
};
use rowser_render::{Color, DisplayList, GlyphBitmap, PaintOp, Rect};
use rowser_text::{PlacedGlyph, rasterize_glyph};

use crate::form::{ToggleKind, toggle_kind};
use crate::hit::RunPath;

/// Errors from [`display_list`]: only the glyph raster seam can fail, and
/// layout already validated the font data, face, and font size, so a
/// failure here signals an internal inconsistency rather than bad input.
#[derive(Debug)]
pub(crate) enum PaintError {
    /// Glyph rasterization rejected the font data, face index, size, or
    /// glyph id.
    Raster(rowser_text::RasterError),
}

impl fmt::Display for PaintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raster(err) => write!(f, "glyph rasterization failed: {err}"),
        }
    }
}

impl std::error::Error for PaintError {}

/// The v0 canvas clear color: white, filling every pixel the content does
/// not cover (the UA stylesheet's root background is a recorded refinement).
const CANVAS_CLEAR: Color = Color::WHITE;

/// The v0 focus ring color: a fixed blue 1 px outline around the focused
/// run's fragments (leg 21). A constant, not a UA-stylesheet value — the
/// ring is interaction chrome, not page content.
const FOCUS_RING: Color = Color::new(0, 95, 204, 255);

/// The v0 control-box color (leg 25): a fixed dark border and checked
/// mark for checkbox/radio controls. A constant like [`FOCUS_RING`] — the
/// real value is a UA-stylesheet matter (recorded refinement).
const CONTROL_BOX: Color = Color::BLACK;

/// Builds the display list for a laid-out document: white clear, then the
/// root box painted in tree order (backgrounds, solid borders, nested
/// blocks, glyph blits), the control boxes for the checkbox/radio runs
/// (leg 25, over their suppressed placeholder ink), plus the focus ring
/// for `focus` when it names a laid-out run (leg 21; `None` paints no
/// ring — the default path is unchanged). `checked` maps the toggled
/// controls' run paths to their checked state (leg 25); a run without an
/// entry paints its identity's seed checkedness.
pub(crate) fn display_list(
    result: &LayoutResult,
    text: &TextContext<'_>,
    focus: Option<&[usize]>,
    checked: &BTreeMap<RunPath, bool>,
) -> Result<DisplayList, PaintError> {
    let mut list = DisplayList::new();
    list.push(PaintOp::Clear {
        color: CANVAS_CLEAR,
    });
    paint_box(
        &mut list,
        &result.root,
        text,
        focus,
        checked,
        &mut Vec::new(),
    )?;
    Ok(list)
}

/// Paints one laid-out box in tree order: background, border strips, then
/// children (blocks recurse, inline groups blit glyphs at the group's font
/// size and ink color). `focus` routes through the box's children by index
/// toward the focused run's ring (leg 21); `checked` resolves the control
/// boxes' checked state (leg 25); `path` accumulates the child indices
/// from the root (the [`RunPath`] prefix) for the checked lookup.
fn paint_box(
    list: &mut DisplayList,
    laid: &LaidBox,
    text: &TextContext<'_>,
    focus: Option<&[usize]>,
    checked: &BTreeMap<RunPath, bool>,
    path: &mut Vec<usize>,
) -> Result<(), PaintError> {
    let style = &laid.style;
    // Background over the border box (the initial `background-clip` is
    // `border-box`); transparent backgrounds paint nothing.
    if style.background.a > 0 {
        push_snapped(list, laid.border_box, style.background);
    }
    // Borders paint only when solid (D34: non-solid borders occupy nothing).
    if style.border_style == BorderStyle::Solid {
        push_borders(list, laid);
    }
    for (index, child) in laid.children.iter().enumerate() {
        // The focus path routes through this box's children by index; only
        // the matching child carries the rest of the path.
        let rest = focus
            .and_then(|focus_path| (focus_path.first() == Some(&index)).then(|| &focus_path[1..]));
        match child {
            LaidChild::Block(block) => {
                path.push(index);
                paint_box(list, block, text, rest, checked, path)?;
                path.pop();
            }
            LaidChild::Inline(inline) => {
                path.push(index);
                for (segment_index, segment) in inline.segments.iter().enumerate() {
                    // Leg 25: a checkbox/radio run's placeholder value
                    // text paints no ink — the control box stands in for
                    // it. Attribution mirrors layout's cluster containment
                    // (D39): a glyph belongs to the run whose byte range in
                    // the joined text contains its cluster.
                    let toggleable: Vec<bool> = segment
                        .runs
                        .iter()
                        .map(|run| toggle_kind(run).is_some())
                        .collect();
                    let ranges = toggleable.iter().any(|owned| *owned).then(|| {
                        let mut ranges = Vec::with_capacity(segment.runs.len());
                        let mut offset = 0usize;
                        for run in &segment.runs {
                            ranges.push(offset..offset + run.text.len());
                            offset += run.text.len();
                        }
                        ranges
                    });
                    for line in &segment.lines {
                        for placed in &line.line.glyphs {
                            if let Some(ranges) = &ranges {
                                let cluster = placed.glyph.cluster as usize;
                                let owned = ranges
                                    .iter()
                                    .zip(&toggleable)
                                    .any(|(range, owned)| *owned && range.contains(&cluster));
                                if owned {
                                    continue;
                                }
                            }
                            push_glyph(
                                list,
                                text,
                                inline.left,
                                line.baseline_y,
                                style.font_size_px,
                                style.color,
                                *placed,
                            )?;
                        }
                    }
                    // Control boxes (leg 25): a checkbox/radio run paints
                    // its box — border plus checked mark — per fragment,
                    // over the suppressed placeholder ink. The checked
                    // state resolves from the toggles map by the run's
                    // full path, falling back to the identity's seed.
                    for (run_index, run) in segment.runs.iter().enumerate() {
                        let Some(kind) = toggle_kind(run) else {
                            continue;
                        };
                        let base = run.identity.as_ref().is_some_and(|id| id.checked);
                        path.push(segment_index);
                        path.push(run_index);
                        let is_checked = checked.get(path).copied().unwrap_or(base);
                        path.pop();
                        path.pop();
                        for fragment in &run.fragments {
                            push_control_box(list, fragment, is_checked, kind);
                        }
                    }
                    // Empty-control boxes (leg 30, D45): an intrinsic-marked
                    // run whose text is empty paints its box — a 1 px border
                    // ring around the box fragment, the control's stand-in
                    // look. Toggleable runs keep the D43 square box (an
                    // empty-valued checkbox/radio is toggleable, and the
                    // ring would double-paint its fragment).
                    for run in segment.runs.iter() {
                        if !run.intrinsic_box || !run.text.is_empty() || toggle_kind(run).is_some()
                        {
                            continue;
                        }
                        for fragment in &run.fragments {
                            push_intrinsic_box(list, fragment);
                        }
                    }
                }
                // The focus ring (leg 21): the path's remaining slice must
                // be exactly [segment, run] to name a run in this group;
                // anything else is an invalid path and paints nothing.
                if let Some([segment, run]) = rest
                    && let Some(laid_run) =
                        inline.segments.get(*segment).and_then(|s| s.runs.get(*run))
                {
                    push_focus_ring(list, laid_run);
                }
                path.pop();
            }
        }
    }
    Ok(())
}

/// Paints one checkbox/radio control box (leg 25): a 1 px border ring
/// around a square one fragment's content height (the font em height,
/// D39) on a side, plus — when checked — the checked mark: an inset
/// square, a check-block for a checkbox and a dot for a radio. The box
/// sits at the run's pen start over the line's content area; the run's
/// placeholder value text paints no ink (suppressed upstream), so the
/// box stands in for the control's look. Strips pixel-snap like every
/// rect (D23); a wrapped run paints one box per fragment (the focus
/// ring's precedent).
fn push_control_box(list: &mut DisplayList, fragment: &RectF, checked: bool, kind: ToggleKind) {
    let side = fragment.height;
    // Border ring: top, right, bottom, left (the push_borders order).
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y,
            width: side,
            height: 1.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x + side - 1.0,
            y: fragment.y + 1.0,
            width: 1.0,
            height: side - 2.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y + side - 1.0,
            width: side,
            height: 1.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y + 1.0,
            width: 1.0,
            height: side - 2.0,
        },
        CONTROL_BOX,
    );
    if !checked {
        return;
    }
    // The checked mark: an inset square — wider for a checkbox (the
    // check-block), narrower for a radio (the dot).
    let inset = match kind {
        ToggleKind::Checkbox => side / 4.0,
        ToggleKind::Radio => side * 3.0 / 8.0,
    };
    push_snapped(
        list,
        RectF {
            x: fragment.x + inset,
            y: fragment.y + inset,
            width: side - 2.0 * inset,
            height: side - 2.0 * inset,
        },
        CONTROL_BOX,
    );
}

/// Paints one empty control's box (leg 30, D45): a 1 px border ring around
/// the run's intrinsic box fragment — the rectangular sibling of the D43
/// control box. The interior stays the canvas (an empty control carries no
/// ink). Strips pixel-snap like every rect (D23).
fn push_intrinsic_box(list: &mut DisplayList, fragment: &RectF) {
    // Border ring: top, right, bottom, left (the push_control_box order).
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y,
            width: fragment.width,
            height: 1.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x + fragment.width - 1.0,
            y: fragment.y + 1.0,
            width: 1.0,
            height: fragment.height - 2.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y + fragment.height - 1.0,
            width: fragment.width,
            height: 1.0,
        },
        CONTROL_BOX,
    );
    push_snapped(
        list,
        RectF {
            x: fragment.x,
            y: fragment.y + 1.0,
            width: 1.0,
            height: fragment.height - 2.0,
        },
        CONTROL_BOX,
    );
}

/// Returns a copy of `list` with every op shifted up by `dy` pixels: rect
/// and glyph y coordinates decrease by `dy` (the scroll offset seam, leg 18,
/// D37). The clear op is unaffected. Used to present a scrolled view of a
/// once-built display list without rebuilding it.
pub(crate) fn translated(list: &DisplayList, dy: i32) -> DisplayList {
    let mut out = DisplayList::new();
    for op in list.ops() {
        match op {
            PaintOp::Clear { color } => out.push(PaintOp::Clear { color: *color }),
            PaintOp::FillRect { rect, color } => out.push(PaintOp::FillRect {
                rect: Rect::new(rect.x, rect.y - dy, rect.width, rect.height),
                color: *color,
            }),
            PaintOp::DrawGlyph {
                bitmap,
                x,
                y,
                color,
            } => out.push(PaintOp::DrawGlyph {
                bitmap: bitmap.clone(),
                x: *x,
                y: y - dy,
                color: *color,
            }),
        }
    }
    out
}

/// Tiles one run's focus ring (leg 21): a 1 px outline outside every hit
/// fragment (D39), as four strips in the solid-border order (top, right,
/// bottom, left). The ring sits outside the content area so the glyph ink
/// stays visible; the strips pixel-snap like every rect (D23) and the
/// rasterizer clips what leaves the canvas.
fn push_focus_ring(list: &mut DisplayList, run: &LaidRun) {
    for fragment in &run.fragments {
        let (x, y, width, height) = (fragment.x, fragment.y, fragment.width, fragment.height);
        push_snapped(
            list,
            RectF {
                x: x - 1.0,
                y: y - 1.0,
                width: width + 2.0,
                height: 1.0,
            },
            FOCUS_RING,
        );
        push_snapped(
            list,
            RectF {
                x: x + width,
                y,
                width: 1.0,
                height,
            },
            FOCUS_RING,
        );
        push_snapped(
            list,
            RectF {
                x: x - 1.0,
                y: y + height,
                width: width + 2.0,
                height: 1.0,
            },
            FOCUS_RING,
        );
        push_snapped(
            list,
            RectF {
                x: x - 1.0,
                y,
                width: 1.0,
                height,
            },
            FOCUS_RING,
        );
    }
}

/// Tiles the border ring with four [`PaintOp::FillRect`] strips (top,
/// right, bottom, left — a deterministic order; solid borders are a single
/// color, so corner overlap is invisible).
fn push_borders(list: &mut DisplayList, laid: &LaidBox) {
    let bb = laid.border_box;
    let top = border_px(&laid.style, Side::Top);
    let right = border_px(&laid.style, Side::Right);
    let bottom = border_px(&laid.style, Side::Bottom);
    let left = border_px(&laid.style, Side::Left);
    let color = laid.style.border_color;
    let inner_height = (bb.height - top - bottom).max(0.0);
    push_snapped(
        list,
        RectF {
            x: bb.x,
            y: bb.y,
            width: bb.width,
            height: top,
        },
        color,
    );
    push_snapped(
        list,
        RectF {
            x: bb.x + bb.width - right,
            y: bb.y + top,
            width: right,
            height: inner_height,
        },
        color,
    );
    push_snapped(
        list,
        RectF {
            x: bb.x,
            y: bb.y + bb.height - bottom,
            width: bb.width,
            height: bottom,
        },
        color,
    );
    push_snapped(
        list,
        RectF {
            x: bb.x,
            y: bb.y + top,
            width: left,
            height: inner_height,
        },
        color,
    );
}

/// Resolves one border side's paint width: px widths paint; `auto` and
/// percentage widths are 0 in the v0 glue (layout resolves percent box
/// values against the containing block, which the display list cannot
/// re-derive — a recorded refinement, D35).
fn border_px(style: &BoxStyle, side: Side) -> f32 {
    match style.border_width.get(side) {
        Length::Px(value) => value.max(0.0),
        Length::Auto | Length::Percent(_) => 0.0,
    }
}

/// Pixel-snaps a layout rectangle and pushes a [`PaintOp::FillRect`] unless
/// it snaps to nothing (D23: the paint model is integer px).
fn push_snapped(list: &mut DisplayList, rect: RectF, color: Color) {
    if let Some(rect) = snapped(rect) {
        list.push(PaintOp::FillRect { rect, color });
    }
}

/// Converts float layout geometry to the integer paint [`Rect`]: each edge
/// floors, so the rect covers every pixel its float edges touch (no
/// sub-pixel seams between adjacent boxes) and degenerates to `None` when
/// it covers nothing. Float-to-int casts saturate, so pathological
/// geometry clamps instead of wrapping.
fn snapped(rect: RectF) -> Option<Rect> {
    let x = rect.x.floor();
    let y = rect.y.floor();
    let width = ((rect.x + rect.width).floor() - x).max(0.0);
    let height = ((rect.y + rect.height).floor() - y).max(0.0);
    if width == 0.0 || height == 0.0 {
        return None;
    }
    Some(Rect::new(x as i32, y as i32, width as u32, height as u32))
}

/// Blits one glyph per the D29/D30 contract: destination
/// `floor(group_left + pen_x + raster_left)` on x and
/// `floor(baseline_y + raster_top)` on y, ink color from the containing
/// box's `color` (coverage supplies the alpha, D30). Glyphs whose bitmap
/// is empty (spaces, `.notdef`) paint nothing and are skipped.
fn push_glyph(
    list: &mut DisplayList,
    text: &TextContext<'_>,
    group_left: f32,
    baseline_y: f32,
    size_px: f32,
    color: Color,
    placed: PlacedGlyph,
) -> Result<(), PaintError> {
    let raster = rasterize_glyph(
        text.font_data,
        text.face_index,
        placed.glyph.glyph_id,
        size_px,
    )
    .map_err(PaintError::Raster)?;
    if raster.width == 0 || raster.height == 0 {
        return Ok(());
    }
    let bitmap = GlyphBitmap::new(raster.coverage, raster.width, raster.height)
        .expect("rasterizer coverage length invariant");
    let x = (group_left + placed.x_px + raster.left as f32).floor() as i32;
    let y = (baseline_y + raster.top as f32).floor() as i32;
    list.push(PaintOp::DrawGlyph {
        bitmap,
        x,
        y,
        color,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_render::Framebuffer;

    /// The committed deterministic fixture font (D28 test-font policy):
    /// compile-time embed keeps the glue tests hermetic and
    /// machine-independent (D30).
    const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
    /// The fixture font's face (the only face in the file).
    const TEXT: TextContext<'_> = TextContext {
        font_data: FONT,
        face_index: 0,
    };
    /// The app's fixed viewport width (the D24 gate canvas): layout renders
    /// at 640 px, as the site-smoke fixtures and screenshot reference do.
    const VIEWPORT_WIDTH: f32 = 640.0;

    /// Lays out `html` through the full pipeline at the fixed viewport.
    fn layout(html: &str) -> LayoutResult {
        rowser_layout::layout_html(html, VIEWPORT_WIDTH, &TEXT)
            .expect("the fixture font is valid; layout must not fail")
    }

    /// Builds the display list for `html` without focus or toggles
    /// (panics on the impossible raster-seam failure).
    fn list_of(html: &str) -> DisplayList {
        display_list(&layout(html), &TEXT, None, &BTreeMap::new())
            .expect("the fixture font must rasterize")
    }

    #[test]
    fn should_start_with_a_white_clear() {
        let list = list_of("<div>hi</div>");
        assert_eq!(
            list.ops().first(),
            Some(&PaintOp::Clear {
                color: Color::WHITE
            })
        );
    }

    #[test]
    fn should_fill_the_border_box_with_an_opaque_background() {
        // div: margin 20 -> border box at (20, 20); width 100 / height 40
        // with no padding/border -> border box 100x40. The text glyph 'x'
        // is unmapped (.notdef, empty bitmap) so no DrawGlyph op appears.
        let list = list_of(
            "<style>div { background: #eef; width: 100px; height: 40px; margin: 20px }</style>\
             <div>x</div>",
        );
        assert_eq!(list.len(), 2, "clear + background only: {:?}", list.ops());
        assert_eq!(
            list.ops()[1],
            PaintOp::FillRect {
                rect: Rect::new(20, 20, 100, 40),
                color: Color::new(238, 238, 255, 255),
            }
        );
    }

    #[test]
    fn should_skip_transparent_and_unmapped_content() {
        // No background declaration -> transparent initial -> no fill;
        // "hi" maps to .notdef (empty bitmaps) -> no glyph ops.
        let list = list_of("<div>hi</div>");
        assert_eq!(list.len(), 1, "only the clear: {:?}", list.ops());
    }

    #[test]
    fn should_tile_solid_borders_as_four_strips() {
        // div: margin 20, 2px solid border, 100x40 content -> border box
        // (20, 20, 104, 44). Strips (top, right, bottom, left):
        // (20,20,104,2), (122,22,2,40), (20,62,104,2), (20,22,2,40).
        let list = list_of(
            "<style>div { border: 2px solid #333; background: #eef; width: 100px; \
             height: 40px; margin: 20px }</style><div>x</div>",
        );
        assert_eq!(list.len(), 6, "clear + background + 4 strips");
        let border = Color::new(51, 51, 51, 255);
        let expected = [
            Rect::new(20, 20, 104, 2), // top
            Rect::new(122, 22, 2, 40), // right
            Rect::new(20, 62, 104, 2), // bottom
            Rect::new(20, 22, 2, 40),  // left
        ];
        assert_eq!(list.ops()[1], expected_background(20, 20, 104, 44));
        for (op, rect) in list.ops()[2..].iter().zip(expected) {
            assert_eq!(
                *op,
                PaintOp::FillRect {
                    rect,
                    color: border
                }
            );
        }
    }

    /// The background fill of the border box at `(x, y, w, h)` in #eef.
    fn expected_background(x: i32, y: i32, width: u32, height: u32) -> PaintOp {
        PaintOp::FillRect {
            rect: Rect::new(x, y, width, height),
            color: Color::new(238, 238, 255, 255),
        }
    }

    #[test]
    fn should_not_paint_non_solid_borders() {
        // Dashed borders parse to BorderStyle::None (D34): layout counts
        // their width as 0 and the glue paints no strips.
        let list = list_of(
            "<style>div { border: 2px dashed red; background: #eef; width: 10px; \
             height: 10px }</style><div>x</div>",
        );
        assert_eq!(
            list.ops(),
            &[
                PaintOp::Clear {
                    color: Color::WHITE
                },
                expected_background(0, 0, 10, 10),
            ],
            "no border strips for non-solid borders"
        );
    }

    #[test]
    fn should_blit_glyphs_at_layout_derived_positions() {
        // p at 64 px em: baseline = 0.8 x 64 = 51.2 (fixture ascent 800 /
        // upem 1000); advances A/B/C = 32.0/38.4/44.8 px; fixture ink at
        // 64 px gives raster left = 3, top = -45 (pinned by the D30 sample
        // reference). Destinations: floor(pen + 3) = 3/35/73,
        // floor(51.2 - 45) = 6.
        let list = list_of("<style>p { font-size: 64px; color: #5a5a5a }</style><p>ABC</p>");
        let ink = Color::new(90, 90, 90, 255);
        let expected = [(3, 6), (35, 6), (73, 6)];
        assert_eq!(list.len(), 4, "clear + three glyph blits");
        for (op, (x, y)) in list.ops()[1..].iter().zip(expected) {
            match op {
                PaintOp::DrawGlyph {
                    bitmap,
                    x: op_x,
                    y: op_y,
                    color,
                } => {
                    assert_eq!((*op_x, *op_y), (x, y));
                    assert_eq!((bitmap.width(), bitmap.height()), (26, 45));
                    assert_eq!(color, &ink);
                }
                other => panic!("expected a DrawGlyph op, got {other:?}"),
            }
        }
    }

    #[test]
    fn should_paint_backgrounds_in_tree_order_before_children() {
        // body red fills first, the nested blue div paints over it.
        let list = list_of(
            "<style>body { background: #f00 } div { background: #00f; width: 10px; \
             height: 10px; margin: 5px }</style><body><div>x</div></body>",
        );
        assert_eq!(
            list.ops(),
            &[
                PaintOp::Clear {
                    color: Color::WHITE
                },
                PaintOp::FillRect {
                    // body: margin box 20 px tall (the div's margin box).
                    rect: Rect::new(0, 0, 640, 20),
                    color: Color::new(255, 0, 0, 255),
                },
                PaintOp::FillRect {
                    rect: Rect::new(5, 5, 10, 10),
                    color: Color::new(0, 0, 255, 255),
                },
            ],
        );
    }

    #[test]
    fn should_snap_fractional_rects_to_covered_pixels() {
        // (0.5, 0.5, 10.5, 10.5) floors to (0, 0) and covers up to
        // floor(11.0) -> 11x11: every touched pixel, no seams.
        let list = list_of(
            "<style>div { background: #00f; width: 10.5px; height: 10.5px; \
             margin: 0.5px }</style><div>x</div>",
        );
        assert_eq!(
            list.ops()[1],
            PaintOp::FillRect {
                rect: Rect::new(0, 0, 11, 11),
                color: Color::new(0, 0, 255, 255),
            }
        );
    }

    #[test]
    fn should_render_glyph_ink_pixels_at_derived_positions() {
        let mut fb = Framebuffer::new(640, 360);
        list_of("<style>p { font-size: 64px; color: #5a5a5a }</style><p>ABC</p>")
            .rasterize(&mut fb);
        // Interior of the 'A' (blit at (3, 6), row 1 col 1): full coverage
        // => exact ink.
        assert_eq!(fb.pixel(4, 7), Some(Color::new(90, 90, 90, 255)));
        // Untouched canvas stays white.
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
        assert_eq!(fb.pixel(300, 300), Some(Color::WHITE));
    }

    #[test]
    fn should_be_deterministic_for_identical_input() {
        let html = "<style>div { border: 2px solid #333; background: #eef }</style>\
                    <div>ABC</div>";
        assert_eq!(list_of(html).ops(), list_of(html).ops());
    }

    #[test]
    fn should_translate_rects_and_glyphs_by_the_scroll_offset() {
        // Background list: clear + one fill at (20, 20, 100, 40); glyph list:
        // clear + three blits at y = 6. Shifting up by 30 subtracts 30 from
        // every y (negative y is legal: the rasterizer clips).
        let bg = list_of(
            "<style>div { background: #eef; width: 100px; height: 40px; margin: 20px }</style>\
             <div></div>",
        );
        let shifted = translated(&bg, 30);
        assert_eq!(shifted.ops()[0], bg.ops()[0], "the clear op is unaffected");
        assert_eq!(
            shifted.ops()[1],
            PaintOp::FillRect {
                rect: Rect::new(20, -10, 100, 40),
                color: Color::new(238, 238, 255, 255),
            }
        );
        let glyphs = list_of("<style>p { font-size: 64px }</style><p>ABC</p>");
        let shifted = translated(&glyphs, 30);
        for (before, after) in glyphs.ops().iter().zip(shifted.ops()) {
            match (before, after) {
                (PaintOp::DrawGlyph { y: y0, .. }, PaintOp::DrawGlyph { y: y1, .. }) => {
                    assert_eq!(*y1, *y0 - 30)
                }
                _ => assert_eq!(before, after),
            }
        }
    }

    #[test]
    fn should_be_identity_at_a_zero_offset() {
        let list = list_of("<style>div { background: #eef; width: 10px; height: 10px }</style>");
        assert_eq!(translated(&list, 0).ops(), list.ops());
    }

    // --- Focus ring (leg 21) -------------------------------------------------
    //
    // Geometry: div margin 20 -> content origin (20, 20); inline left 20;
    // 16 px em: baseline = 20 + 12.8 = 32.8; the "AB" run's fragment is
    // (20, 20, 17.6, 16.0) (D39 content area). The ring is a 1 px outline
    // outside every fragment, strips in the border order (top, right,
    // bottom, left), pixel-snapped like every rect (D23).

    /// The v0 focus ring color (must match the implementation constant).
    fn ring_color() -> Color {
        Color::new(0, 95, 204, 255)
    }

    /// The focused run's HTML: div margin 20 wrapping an anchor "AB".
    const RING_HTML: &str =
        "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";

    /// Focus paths naming the anchor's run in [`RING_HTML`]'s tree.
    fn ring_path() -> Vec<usize> {
        vec![0, 0, 0, 0] // div (child 0) > inline (child 0) > segment 0 > run 0
    }

    /// Counts the ring-colored fill strips in a list.
    fn ring_strips(list: &DisplayList) -> Vec<Rect> {
        list.ops()
            .iter()
            .filter_map(|op| match op {
                PaintOp::FillRect { rect, color } if *color == ring_color() => Some(*rect),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn should_paint_a_focus_ring_around_the_focused_run() {
        let result = layout(RING_HTML);
        let list = display_list(&result, &TEXT, Some(&ring_path()), &BTreeMap::new())
            .expect("the fixture font must rasterize");
        // Fragment (20, 20, 17.6, 16.0) -> ring strips, snapped:
        // top (19, 19, 19, 1), right (37, 20, 1, 16),
        // bottom (19, 36, 19, 1), left (19, 20, 1, 16).
        assert_eq!(
            ring_strips(&list),
            vec![
                Rect::new(19, 19, 19, 1),
                Rect::new(37, 20, 1, 16),
                Rect::new(19, 36, 19, 1),
                Rect::new(19, 20, 1, 16),
            ]
        );
    }

    #[test]
    fn should_paint_no_ring_without_focus() {
        // The default path is unchanged: no focus -> no ring strips (the
        // byte-compared gate references cover the pixel side).
        let result = layout(RING_HTML);
        let list = display_list(&result, &TEXT, None, &BTreeMap::new())
            .expect("the fixture font must rasterize");
        assert!(ring_strips(&list).is_empty(), "no ring without focus");
        // An invalid focus path (no such child) must not panic or paint.
        let invalid = display_list(&result, &TEXT, Some(&[0, 9, 0]), &BTreeMap::new())
            .expect("the fixture font must rasterize");
        assert!(
            ring_strips(&invalid).is_empty(),
            "an invalid path paints no ring"
        );
        // A path ending at a block child (never a run) paints no ring.
        let truncated = display_list(&result, &TEXT, Some(&[0]), &BTreeMap::new())
            .expect("the fixture font must rasterize");
        assert!(
            ring_strips(&truncated).is_empty(),
            "a truncated path paints no ring"
        );
    }

    #[test]
    fn should_ring_every_fragment_of_a_wrapped_run() {
        // Width 40: the span's run touches both lines (D39 layout test);
        // each fragment gets its own ring (8 strips).
        let result = layout(
            "<body><style>div { width: 40px }</style>\
             <div>AB <span>AB AB</span></div></body>",
        );
        let list = display_list(&result, &TEXT, Some(&[0, 0, 0, 1]), &BTreeMap::new())
            .expect("the fixture font must rasterize");
        assert_eq!(
            ring_strips(&list).len(),
            8,
            "two fragments, four strips each"
        );
    }

    #[test]
    fn should_route_the_focus_path_through_nested_blocks() {
        // body > div > p > inline > segment 0 > run 0: the path routes
        // through both block levels.
        let result = layout("<body><div><p><a href=\"x\">AB</a></p></div></body>");
        let list = display_list(&result, &TEXT, Some(&[0, 0, 0, 0, 0]), &BTreeMap::new())
            .expect("the fixture font must rasterize");
        assert_eq!(ring_strips(&list).len(), 4, "one fragment, four strips");
    }

    #[test]
    fn should_rasterize_the_focus_ring_pixels() {
        let result = layout(RING_HTML);
        let mut fb = Framebuffer::new(640, 360);
        display_list(&result, &TEXT, Some(&ring_path()), &BTreeMap::new())
            .expect("the fixture font must rasterize")
            .rasterize(&mut fb);
        let ring = ring_color();
        // One pixel inside each strip (the strips sit outside the fragment).
        assert_eq!(fb.pixel(19, 19), Some(ring), "top strip");
        assert_eq!(fb.pixel(37, 28), Some(ring), "right strip");
        assert_eq!(fb.pixel(25, 36), Some(ring), "bottom strip");
        assert_eq!(fb.pixel(19, 28), Some(ring), "left strip");
        // Just outside the ring: untouched canvas.
        assert_eq!(fb.pixel(18, 19), Some(Color::WHITE));
        // Without focus the same pixel is blank.
        let mut blank = Framebuffer::new(640, 360);
        display_list(&result, &TEXT, None, &BTreeMap::new())
            .expect("the fixture font must rasterize")
            .rasterize(&mut blank);
        assert_eq!(blank.pixel(19, 19), Some(Color::WHITE));
    }

    // --- Control boxes (leg 25) -------------------------------------------------
    //
    // Geometry: a bare body's inline group sits at the origin; a default
    // checkbox's value "on" shapes to two unmapped glyphs (.notdef advance
    // 300 units each: 4.8 px at 16 px em) — the fragment is
    // (0, 0, 9.6, 16.0). The control box is a 16 px square (the fragment's
    // content height) at the fragment's origin: 1 px border strips plus,
    // when checked, the inset mark.

    /// The v0 control-box color (must match the implementation constant).
    fn box_color() -> Color {
        Color::BLACK
    }

    /// Counts the control-box-colored fill rects in a list.
    fn box_strips(list: &DisplayList) -> Vec<Rect> {
        list.ops()
            .iter()
            .filter_map(|op| match op {
                PaintOp::FillRect { rect, color } if *color == box_color() => Some(*rect),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn should_paint_an_unchecked_control_box() {
        // Border strips (top, right, bottom, left) of the (0, 0, 16, 16)
        // box: (0,0,16,1), (15,1,1,14), (0,15,16,1), (0,1,1,14).
        let list = list_of("<body><input type=\"checkbox\"></body>");
        assert_eq!(
            box_strips(&list),
            vec![
                Rect::new(0, 0, 16, 1),
                Rect::new(15, 1, 1, 14),
                Rect::new(0, 15, 16, 1),
                Rect::new(0, 1, 1, 14),
            ],
            "the unchecked box: border only"
        );
        // The box paints without focus — it is the control's look, not
        // interaction chrome (every list_of call passes None focus).
    }

    #[test]
    fn should_paint_the_checked_mark_only_when_checked() {
        // The checked attribute seeds the checked state: a checkbox mark
        // is an inset square (side/4 = 4 px: the (4, 4, 8, 8) check-block).
        let checked = list_of("<body><input type=\"checkbox\" checked></body>");
        let strips = box_strips(&checked);
        assert_eq!(strips.len(), 5, "4 border strips + the mark");
        assert!(strips.contains(&Rect::new(4, 4, 8, 8)), "the check-block");
        // Without the attribute: no mark.
        let unchecked = list_of("<body><input type=\"checkbox\"></body>");
        assert_eq!(box_strips(&unchecked).len(), 4, "no mark without the seed");
        // A radio's mark is the narrower dot (3*side/8 = 6 px inset).
        let radio = list_of("<body><input type=\"radio\" checked></body>");
        let strips = box_strips(&radio);
        assert_eq!(strips.len(), 5);
        assert!(strips.contains(&Rect::new(6, 6, 4, 4)), "the radio dot");
    }

    #[test]
    fn should_honor_a_toggled_override_over_the_seed() {
        // The toggles map overrides the identity's seed in both directions
        // (the lookup keys by the run's full path: [0, 0, 0] here).
        let mut toggles = BTreeMap::new();
        toggles.insert(vec![0, 0, 0], true);
        let result = layout("<body><input type=\"checkbox\"></body>");
        let list =
            display_list(&result, &TEXT, None, &toggles).expect("the fixture font must rasterize");
        assert!(
            box_strips(&list).contains(&Rect::new(4, 4, 8, 8)),
            "toggled on over an unchecked seed"
        );
        let mut toggles = BTreeMap::new();
        toggles.insert(vec![0, 0, 0], false);
        let result = layout("<body><input type=\"checkbox\" checked></body>");
        let list =
            display_list(&result, &TEXT, None, &toggles).expect("the fixture font must rasterize");
        assert_eq!(
            box_strips(&list).len(),
            4,
            "toggled off over a checked seed"
        );
    }

    #[test]
    fn should_route_the_checked_lookup_through_nested_blocks() {
        // A checkbox inside a div resolves its override at the full path
        // [0, 0, 0, 0] (div child 0 > inline child 0 > segment 0 > run 0).
        let mut toggles = BTreeMap::new();
        toggles.insert(vec![0, 0, 0, 0], true);
        let result = layout("<body><div><input type=\"checkbox\"></div></body>");
        let list =
            display_list(&result, &TEXT, None, &toggles).expect("the fixture font must rasterize");
        assert!(
            box_strips(&list).contains(&Rect::new(4, 4, 8, 8)),
            "the nested checkbox honors its override"
        );
    }

    #[test]
    fn should_suppress_the_placeholder_glyphs_of_a_toggleable_run() {
        // A checkbox whose value maps ("A"): without suppression the value
        // text would blit next to the box; the placeholder ink is gone.
        let list = list_of("<body><input type=\"checkbox\" value=\"A\"></body>");
        assert!(
            !list
                .ops()
                .iter()
                .any(|op| matches!(op, PaintOp::DrawGlyph { .. })),
            "the checkbox's placeholder text paints no ink: {:?}",
            list.ops()
        );
        assert_eq!(box_strips(&list).len(), 4, "the box still paints");
        // A text input's value is NOT suppressed (it is not toggleable).
        let list = list_of("<body><input type=\"text\" value=\"A\"></body>");
        assert!(
            list.ops()
                .iter()
                .any(|op| matches!(op, PaintOp::DrawGlyph { .. })),
            "the text input's ink stays"
        );
        // The suppression attribution spans runs: a mapped toggleable run
        // between mapped text runs suppresses only its own glyphs.
        let list = list_of("<body>A<input type=\"checkbox\" value=\"B\">C</body>");
        let blits: Vec<_> = list
            .ops()
            .iter()
            .filter(|op| matches!(op, PaintOp::DrawGlyph { .. }))
            .collect();
        assert_eq!(
            blits.len(),
            2,
            "the two text glyphs stay, the checkbox's go"
        );
    }

    // --- Empty-control boxes (leg 30, D45) ---------------------------------------
    //
    // An intrinsic-box run whose text is empty paints its box: a 1 px
    // border ring around the box fragment (the D43 control box's
    // rectangular sibling). Toggleable runs keep the D43 square box.

    #[test]
    fn should_paint_an_empty_controls_box_ring() {
        // <body><input></body>: the empty input's box is (0, 0, 160, 16)
        // (10 em at 16 px); the ring strips pixel-snap like every rect.
        let list = list_of("<body><input></body>");
        assert_eq!(
            box_strips(&list),
            vec![
                Rect::new(0, 0, 160, 1),
                Rect::new(159, 1, 1, 14),
                Rect::new(0, 15, 160, 1),
                Rect::new(0, 1, 1, 14),
            ],
            "the empty control's border ring"
        );
    }

    #[test]
    fn should_not_paint_a_ring_for_a_value_carrying_control() {
        // v0: the box paints only while the control's value is empty —
        // a valued control keeps its D41/D42 value-text look.
        let list = list_of("<body><input type=\"text\" value=\"A\"></body>");
        assert!(
            box_strips(&list).is_empty(),
            "a value-carrying control has no box (v0)"
        );
    }

    #[test]
    fn should_keep_the_square_box_for_an_empty_checkbox() {
        // An empty-valued checkbox is toggleable: the D43 square box (at
        // the box fragment's origin) owns its look; the ring would
        // double-paint the fragment.
        let list = list_of("<body><input type=\"checkbox\" value=\"\"></body>");
        assert_eq!(
            box_strips(&list),
            vec![
                Rect::new(0, 0, 16, 1),
                Rect::new(15, 1, 1, 14),
                Rect::new(0, 15, 16, 1),
                Rect::new(0, 1, 1, 14),
            ],
            "the D43 square box, not the ring"
        );
    }

    #[test]
    fn should_rasterize_an_empty_controls_box() {
        let list = list_of("<body><input></body>");
        let mut fb = Framebuffer::new(640, 360);
        list.rasterize(&mut fb);
        let box_color = box_color();
        // One pixel inside each ring strip.
        assert_eq!(fb.pixel(80, 0), Some(box_color), "top strip");
        assert_eq!(fb.pixel(159, 8), Some(box_color), "right strip");
        assert_eq!(fb.pixel(80, 15), Some(box_color), "bottom strip");
        assert_eq!(fb.pixel(0, 8), Some(box_color), "left strip");
        // The interior stays the canvas (an empty control carries no ink).
        assert_eq!(fb.pixel(80, 8), Some(Color::WHITE));
    }
}
