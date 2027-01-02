//! Display-list production: laid-out geometry ([rowser-layout]) becomes paint
//! ops ([rowser_render]) — the glue between Phase 2 layout and the Phase 1
//! paint pipeline (leg 16, docs/decisions.md D35).
//!
//! Paint order is two-pass (leg 46, D54): a white [`PaintOp::Clear`]
//! (the v0 canvas default — the UA stylesheet is a recorded refinement),
//! then pass 1 paints every [`LaidBox`] in tree order **skipping positioned
//! subtrees** (per box: its background fill over the border box, its
//! solid-border strips, then its children — blocks recurse; inline groups
//! blit glyphs), and pass 2 paints the top-level positioned boxes in
//! document order above the in-flow content (the CSS paint order for
//! positioned descendants; nested positioned boxes paint with their outer
//! box, once). Glyph blits follow the D29/D30 contract: the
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
//! [`rowser_text::FontSystem`] is a recorded refinement.

use std::collections::BTreeMap;
use std::fmt;

use rowser_layout::{
    BorderStyle, BoxStyle, LaidBox, LaidChild, LaidRun, LaidSegment, LayoutResult, Length,
    Position, RectF, Side, TextContext,
};
use rowser_render::{Color, DisplayList, GlyphBitmap, PaintOp, Rect};
use rowser_script::MediaDisplayState;
use rowser_text::{PlacedGlyph, font_metrics, rasterize_glyph};

use crate::form::{ToggleKind, toggle_kind};
use crate::hit::RunPath;

/// Errors from [`display_list`]: only the glyph raster and caret
/// font-metrics seams can fail, and layout already validated the font
/// data, face, and font size, so a failure here signals an internal
/// inconsistency rather than bad input.
#[derive(Debug)]
pub(crate) enum PaintError {
    /// Glyph rasterization rejected the font data, face index, size, or
    /// glyph id.
    Raster(rowser_text::RasterError),
    /// The caret's font-metrics read rejected the font data or face
    /// (leg 33): layout validated the same seam for the same face, so a
    /// failure here signals an internal inconsistency (D35).
    Metrics(rowser_text::MetricsError),
}

impl fmt::Display for PaintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raster(err) => write!(f, "glyph rasterization failed: {err}"),
            Self::Metrics(err) => write!(f, "caret font metrics failed: {err}"),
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

/// The v0 caret color (leg 33): the focus-ring chrome color — the caret
/// is interaction chrome like the ring, not UA content (the real value
/// is a UA-stylesheet matter; a recorded refinement).
const CARET: Color = Color::new(0, 95, 204, 255);

/// Builds the display list for a laid-out document: white clear, then the
/// root box painted in tree order (backgrounds, solid borders, nested
/// blocks, glyph blits), the control boxes for the checkbox/radio runs
/// (leg 25, over their suppressed placeholder ink), plus the focus ring
/// for `focus` when it names a laid-out run (leg 21; `None` paints no
/// ring — the default path is unchanged) and — when `focus` names a
/// text-editable run — the caret bar at `caret`'s character index (leg
/// 33; `None` paints no caret). `checked` maps the toggled controls' run
/// paths to their checked state (leg 25); a run without an entry paints
/// its identity's seed checkedness. `media_states` carries the realm's
/// media display states (the D177 read seam): a media box's paint rides
/// its state's glyph/progress/text; a box without state rides the
/// default (paused, zero position, unknown duration). `captions` carries
/// the active caption texts per media element id (the D189 display
/// seat): a video box with a caption paints the text over its area.
pub(crate) fn display_list(
    result: &LayoutResult,
    text: &TextContext<'_>,
    focus: Option<&[usize]>,
    checked: &BTreeMap<RunPath, bool>,
    caret: Option<usize>,
    media_states: &[MediaDisplayState],
    captions: &[(usize, String)],
) -> Result<DisplayList, PaintError> {
    let mut list = DisplayList::new();
    list.push(PaintOp::Clear {
        color: CANVAS_CLEAR,
    });
    // Pass 1: tree order, skipping positioned subtrees (leg 46, D54).
    paint_box(
        &mut list,
        &result.root,
        text,
        focus,
        checked,
        caret,
        media_states,
        captions,
        &mut Vec::new(),
        true,
    )?;
    // Pass 2: the top-level positioned boxes in document order, above the
    // in-flow content — the CSS paint order for positioned descendants
    // (leg 46, D54). Nested positioned boxes paint with their outer box,
    // once.
    let mut entries = Vec::new();
    collect_positioned(&result.root, &mut Vec::new(), focus, &mut entries);
    for mut entry in entries {
        paint_box(
            &mut list,
            entry.laid,
            text,
            entry.focus,
            checked,
            caret,
            media_states,
            captions,
            &mut entry.path,
            false,
        )?;
    }
    Ok(list)
}

/// One top-level positioned box collected for the pass-2 paint (leg 46,
/// D54): the laid box, its child-index path from the root (the `checked`
/// lookup's prefix), and the focus path's remaining slice (the ring/caret
/// routing — `None` when the focus path does not route through the box).
struct PositionedEntry<'laid, 'focus> {
    laid: &'laid LaidBox,
    path: Vec<usize>,
    focus: Option<&'focus [usize]>,
}

/// Collects the top-level positioned boxes (leg 46, D54) in document
/// order: a positioned box whose ancestor chain carries no other
/// positioned box. Positioned subtrees are not recursed into — their
/// nested positioned boxes paint with the outer box in the pass-2 paint.
fn collect_positioned<'laid, 'focus>(
    laid: &'laid LaidBox,
    path: &mut Vec<usize>,
    focus: Option<&'focus [usize]>,
    out: &mut Vec<PositionedEntry<'laid, 'focus>>,
) {
    for (index, child) in laid.children.iter().enumerate() {
        let LaidChild::Block(block) = child else {
            // Inline groups never carry positioned boxes (v0: position
            // applies to block boxes — recorded).
            continue;
        };
        if block.style.position != Position::Static {
            path.push(index);
            let focus_rest = focus
                .filter(|focus| focus.starts_with(path.as_slice()))
                .map(|focus| &focus[path.len()..]);
            out.push(PositionedEntry {
                laid: block,
                path: path.clone(),
                focus: focus_rest,
            });
            path.pop();
            continue;
        }
        // Recurse through non-positioned blocks.
        path.push(index);
        collect_positioned(block, path, focus, out);
        path.pop();
    }
}

/// Paints one laid-out box in tree order: background, border strips, then
/// children (blocks recurse, inline groups blit glyphs at the group's font
/// size and ink color). `focus` routes through the box's children by index
/// toward the focused run's ring (leg 21); `checked` resolves the control
/// boxes' checked state (leg 25); `path` accumulates the child indices
/// from the root (the [`RunPath`] prefix) for the checked lookup; leg 46
/// added the `skip_positioned` pass flag (the arg count follows the
/// `layout_inline_segment`/`run_fragment` precedent).
#[allow(clippy::too_many_arguments)]
fn paint_box(
    list: &mut DisplayList,
    laid: &LaidBox,
    text: &TextContext<'_>,
    focus: Option<&[usize]>,
    checked: &BTreeMap<RunPath, bool>,
    caret: Option<usize>,
    media_states: &[MediaDisplayState],
    captions: &[(usize, String)],
    path: &mut Vec<usize>,
    skip_positioned: bool,
) -> Result<(), PaintError> {
    // The media hook (leg 169, D177): a media box's chrome stands in for
    // the generic box paint — the realm display state rides the controls
    // bar; the fallback content does not paint in v0 (the recorded
    // refinement). Leg 181 (D189): the box's identity also pairs the
    // caption text (the display seat's payload) — the text paints over
    // the video area when a caption rides the id.
    if let Some(media) = laid.media.as_ref() {
        let state = media_states.iter().find(|s| s.id == media.index);
        let caption = captions
            .iter()
            .find(|(caption_id, _)| *caption_id == media.index)
            .map(|(_, caption_text)| caption_text.as_str());
        crate::media_paint::paint_media_box(list, laid, state, caption);
        return Ok(());
    }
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
        // Pass 1 skips positioned subtrees: they paint in pass 2, above
        // the in-flow content (leg 46, D54).
        if skip_positioned
            && matches!(child, LaidChild::Block(block) if block.style.position != Position::Static)
        {
            continue;
        }
        // The focus path routes through this box's children by index; only
        // the matching child carries the rest of the path.
        let rest = focus
            .and_then(|focus_path| (focus_path.first() == Some(&index)).then(|| &focus_path[1..]));
        match child {
            LaidChild::Block(block) => {
                path.push(index);
                paint_box(
                    list,
                    block,
                    text,
                    rest,
                    checked,
                    caret,
                    media_states,
                    captions,
                    path,
                    skip_positioned,
                )?;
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
                // The caret glyph (leg 33): the focused text-editable
                // control paints a 1 px bar at its caret offset — the
                // same [segment, run] routing and the same fail-closed
                // editability check as the editing seam.
                if let Some(caret) = caret
                    && let Some([seg_index, run_index]) = rest
                    && let Some(laid_run) = inline
                        .segments
                        .get(*seg_index)
                        .and_then(|s| s.runs.get(*run_index))
                    && crate::form::is_text_editable(laid_run)
                    && let Some(segment) = inline.segments.get(*seg_index)
                {
                    push_caret(
                        list,
                        text,
                        inline.left,
                        style.font_size_px,
                        segment,
                        *run_index,
                        caret,
                    )?;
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

/// Paints one caret bar (leg 33): a 1 px rect at the caret offset's pen
/// over the caret's line content area, in the [`CARET`] chrome color.
/// The pen mirrors layout's internal `pen_at` (D45): the first glyph at
/// or after the offset, else the last glyph's advance point, else 0 —
/// glyph positions are relative to the group's left edge. An empty
/// intrinsic control (D45's box) carries the caret inside its 1 px ring.
/// Fails closed (paints nothing) when the segment carries no lines.
fn push_caret(
    list: &mut DisplayList,
    text: &TextContext<'_>,
    group_left: f32,
    size_px: f32,
    segment: &LaidSegment,
    run_index: usize,
    caret: usize,
) -> Result<(), PaintError> {
    let run = &segment.runs[run_index];
    // An empty intrinsic control's caret sits inside its D45 ring.
    if run.text.is_empty() && run.intrinsic_box {
        if let Some(fragment) = run.fragments.first() {
            push_snapped(
                list,
                RectF {
                    x: fragment.x + 1.0,
                    y: fragment.y + 1.0,
                    width: 1.0,
                    height: fragment.height - 2.0,
                },
                CARET,
            );
        }
        return Ok(());
    }
    // The caret character index -> the byte offset in the run's text (the
    // run's text is the control's current value after an edit relayout);
    // an index past the end lands at the text's end.
    let byte_in_run = run
        .text
        .char_indices()
        .nth(caret)
        .map(|(byte, _)| byte)
        .unwrap_or(run.text.len());
    // The run's byte range in the segment's joined text: the runs' texts
    // concatenate to it (D39's invariant; layout attributes glyphs by
    // cluster containment against the same joined text).
    let run_start: usize = segment.runs[..run_index]
        .iter()
        .map(|run| run.text.len())
        .sum();
    let offset = run_start + byte_in_run;
    // The caret's line: the first line with a glyph at or after the
    // offset (the pen_at rule); a glyph-less run lands on the last line.
    let Some(line) = segment
        .lines
        .iter()
        .find(|laid| {
            laid.line
                .glyphs
                .iter()
                .any(|placed| placed.glyph.cluster as usize >= offset)
        })
        .or_else(|| segment.lines.last())
    else {
        return Ok(());
    };
    let metrics = font_metrics(text.font_data, text.face_index).map_err(PaintError::Metrics)?;
    let units_per_em = metrics.units_per_em;
    let pen = caret_pen_x(&line.line.glyphs, offset, size_px, units_per_em);
    let ascent_px = metrics.ascent / units_per_em * size_px;
    let height_px = metrics.height() / units_per_em * size_px;
    push_snapped(
        list,
        RectF {
            x: group_left + pen,
            y: line.baseline_y - ascent_px,
            width: 1.0,
            height: height_px,
        },
        CARET,
    );
    Ok(())
}

/// The pen x at a byte offset of the shaped text on a laid line, in px
/// relative to the line box's left edge — the caret's mirror of layout's
/// internal `pen_at` (D45): the first glyph at or after the offset; the
/// last glyph's advance point when the offset ends the line; 0 for a
/// glyph-less line. Glyphs are in logical order (clusters ascend in LTR
/// — v0 shapes LTR).
fn caret_pen_x(glyphs: &[PlacedGlyph], offset: usize, size_px: f32, units_per_em: f32) -> f32 {
    for placed in glyphs {
        if placed.glyph.cluster as usize >= offset {
            return placed.x_px;
        }
    }
    glyphs.last().map_or(0.0, |placed| {
        placed.x_px + placed.glyph.x_advance as f32 * size_px / units_per_em
    })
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
pub(crate) fn push_snapped(list: &mut DisplayList, rect: RectF, color: Color) {
    if let Some(rect) = snapped(rect) {
        list.push(PaintOp::FillRect { rect, color });
    }
}

/// The strip-snap's dust tolerance, in f32 ULP (D130): the layout's float
/// arithmetic leaves coordinates one ULP below the integers they represent
/// (10.999999 for 11 — the leg-31 valueless-row fragments), and the
/// per-edge floor amplifies that dust into a 1 px jump (a 17 px box at a
/// 1 px-shifted origin, a jittered pen). An edge within [`SNAP_ULPS`] ULP
/// of the next integer snaps to it; truly fractional edges (30.6) floor
/// as before. Near zero the ULP scale vanishes, so a small absolute floor
/// keeps the tolerance meaningful.
const SNAP_ULPS: f32 = 8.0;
const SNAP_MIN_BAND: f32 = 1e-6;

/// Floors `v`, lifting values within the dust band below the next integer
/// up to it (D130).
fn snap_edge(v: f32) -> f32 {
    let band = (v.abs() * f32::EPSILON * SNAP_ULPS).max(SNAP_MIN_BAND);
    (v + band).floor()
}

/// Converts float layout geometry to the integer paint [`Rect`]: each edge
/// floors — dust-tolerant (D130) — so the rect covers every pixel its float
/// edges touch (no sub-pixel seams between adjacent boxes) and degenerates
/// to `None` when it covers nothing. Float-to-int casts saturate, so
/// pathological geometry clamps instead of wrapping.
fn snapped(rect: RectF) -> Option<Rect> {
    let x = snap_edge(rect.x);
    let y = snap_edge(rect.y);
    let width = (snap_edge(rect.x + rect.width) - x).max(0.0);
    let height = (snap_edge(rect.y + rect.height) - y).max(0.0);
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
        display_list(&layout(html), &TEXT, None, &BTreeMap::new(), None, &[], &[])
            .expect("the fixture font must rasterize")
    }

    /// Builds the display list for `html` with the given media display
    /// states riding (the D177 media rendering shape).
    fn list_of_media(html: &str, states: &[MediaDisplayState]) -> DisplayList {
        display_list(
            &layout(html),
            &TEXT,
            None,
            &BTreeMap::new(),
            None,
            states,
            &[],
        )
        .expect("the fixture font must rasterize")
    }

    /// Builds the display list for `html` with the given media display
    /// states + caption texts riding (the D189 captions display shape —
    /// the captions pair as `(id, text)` entries keyed by the media
    /// box's identity).
    fn list_of_media_captions(
        html: &str,
        states: &[MediaDisplayState],
        captions: &[(usize, String)],
    ) -> DisplayList {
        display_list(
            &layout(html),
            &TEXT,
            None,
            &BTreeMap::new(),
            None,
            states,
            captions,
        )
        .expect("the fixture font must rasterize")
    }

    // --- The media element rendering (leg 169, D177) ------------------------
    //
    // The display-list glue rides the media boxes' realm display states
    // through the media paint layer: the video area placeholder, the
    // controls bar (the play/pause glyph + the progress track/fill + the
    // time text). The geometry pins are the D177 design set (the bar
    // rides the box's bottom 28 px; the button zone 4+20; the track
    // 6 px centred; the time text at scale 2, right-aligned).

    #[test]
    fn should_paint_a_video_box_with_its_dark_area_and_controls_bar() {
        let list = list_of_media(
            "<video controls></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(10.0),
            }],
        );
        let black = Color::new(0, 0, 0, 255);
        assert!(
            fills_with(&list, black).contains(&Rect::new(0, 0, 300, 150)),
            "the video area placeholder covers the border box"
        );
        let bar = Color::new(40, 40, 40, 255);
        assert!(
            fills_with(&list, bar).contains(&Rect::new(0, 122, 300, 28)),
            "the controls bar rides the box's bottom 28 px"
        );
        let track = Color::new(100, 100, 100, 255);
        assert!(
            fills_with(&list, track).contains(&Rect::new(28, 133, 176, 6)),
            "the progress track rides between the button zone and the time text"
        );
    }

    #[test]
    fn should_paint_the_pause_glyph_when_playing() {
        let list = list_of_media(
            "<video controls></video>",
            &[MediaDisplayState {
                id: 0,
                paused: false,
                current_time: 0.0,
                duration: Some(10.0),
            }],
        );
        let white = Color::new(255, 255, 255, 255);
        let fills = fills_with(&list, white);
        assert!(
            fills.contains(&Rect::new(10, 130, 3, 12))
                && fills.contains(&Rect::new(15, 130, 3, 12)),
            "the pause glyph rides two vertical bars in the button zone"
        );
    }

    #[test]
    fn should_paint_the_play_triangle_when_paused() {
        let list = list_of_media(
            "<video controls></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(10.0),
            }],
        );
        let white = Color::new(255, 255, 255, 255);
        let strips: Vec<Rect> = fills_with(&list, white)
            .into_iter()
            .filter(|r| r.height == 1 && r.x == 9)
            .collect();
        assert_eq!(strips.len(), 11, "the scanline triangle rides 11 strips");
        assert!(
            strips.contains(&Rect::new(9, 136, 10, 1)),
            "the triangle's middle row reaches full width"
        );
    }

    #[test]
    fn should_fill_the_progress_by_the_time_fraction() {
        let list = list_of_media(
            "<video controls></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 5.0,
                duration: Some(10.0),
            }],
        );
        let white = Color::new(255, 255, 255, 255);
        assert!(
            fills_with(&list, white).contains(&Rect::new(28, 133, 88, 6)),
            "the half-position fills half the track"
        );
    }

    #[test]
    fn should_paint_an_audio_bar_over_its_whole_box() {
        let list = list_of_media(
            "<audio controls></audio>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(1.0),
            }],
        );
        let bar = Color::new(40, 40, 40, 255);
        assert!(
            fills_with(&list, bar).contains(&Rect::new(0, 0, 300, 28)),
            "the audio bar is the whole box"
        );
        let black = Color::new(0, 0, 0, 255);
        assert!(
            fills_with(&list, black).is_empty(),
            "the audio box has no video area"
        );
    }

    #[test]
    fn should_ride_the_default_state_when_no_display_state_rides() {
        let list = list_of_media("<video controls></video>", &[]);
        let black = Color::new(0, 0, 0, 255);
        let bar = Color::new(40, 40, 40, 255);
        assert!(
            fills_with(&list, black).contains(&Rect::new(0, 0, 300, 150)),
            "the video area rides without state"
        );
        assert!(
            fills_with(&list, bar).contains(&Rect::new(0, 122, 300, 28)),
            "the controls bar rides without state"
        );
        let white = Color::new(255, 255, 255, 255);
        assert!(
            fills_with(&list, white)
                .iter()
                .any(|r| r.height == 1 && r.x == 9),
            "the default state rides the paused glyph"
        );
    }

    #[test]
    fn should_skip_the_generic_box_paint_for_a_media_box() {
        // The media chrome stands in for the generic box paint: a CSS
        // background on the video does not ride (the recorded refinement).
        let list = list_of_media(
            "<style>video { background: red }</style><video controls></video>",
            &[],
        );
        let red = Color::new(255, 0, 0, 255);
        assert!(
            fills_with(&list, red).is_empty(),
            "the media chrome stands in for the generic box paint"
        );
    }

    // --- The captions cue display (leg 181 — the D189 slice) --------------
    //
    // The display seat rides the display-list glue: the active caption
    // text paints over the `<video>` box's area (the bottom-centered
    // line stack — the D158 band-glyph surface at scale 2; the D189
    // design set: the 4 px bottom margin, the 12 px line pitch (the 10
    // px glyph + the 2 px gap), the truncation at the box width). The
    // geometry pins are the D189 design set.

    #[test]
    fn should_paint_the_caption_bottom_centered_over_the_video_area() {
        // "Hi" — 2 chars at scale 2 (the advance 8 — the trailing gap
        // rides): line width 16; centered x = (300-16)/2 = 142; no
        // controls → the area is the whole box; the line's top y =
        // 150 - 4 (margin) - 10 (glyph height) = 136. 'H' row 0 = 5 →
        // the left column rides (142, 136).
        let list = list_of_media_captions(
            "<video></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(1.0),
            }],
            &[(0, "Hi".to_owned())],
        );
        let black = Color::new(0, 0, 0, 255);
        let white = Color::new(255, 255, 255, 255);
        assert!(
            fills_with(&list, black).contains(&Rect::new(0, 0, 300, 150)),
            "the video area placeholder covers the box"
        );
        assert!(
            fills_with(&list, white).contains(&Rect::new(142, 136, 2, 2)),
            "the caption line rides bottom-centered over the video area"
        );
    }

    #[test]
    fn should_paint_the_caption_above_the_controls_bar() {
        // With controls the area excludes the bar: the line's top y =
        // 122 - 4 - 10 = 108.
        let list = list_of_media_captions(
            "<video controls></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(1.0),
            }],
            &[(0, "Hi".to_owned())],
        );
        let white = Color::new(255, 255, 255, 255);
        assert!(
            fills_with(&list, white).contains(&Rect::new(142, 108, 2, 2)),
            "the caption rides above the bar (the area excludes the \
             bottom 28 px)"
        );
    }

    #[test]
    fn should_stack_multi_line_captions_upward_from_the_bottom() {
        // "One\nTwo" — two lines at the 12 px pitch: the last line's
        // top rides the bottom margin (136); the first line rides one
        // pitch above (124). "One" — 3 chars: x = (300-24)/2 = 138;
        // 'O' row 0 = 2 → the center column rides (140, 124). "Two" —
        // 'T' row 0 = 7 → the left column rides (138, 136).
        let list = list_of_media_captions(
            "<video></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(1.0),
            }],
            &[(0, "One\nTwo".to_owned())],
        );
        let white = Color::new(255, 255, 255, 255);
        let fills = fills_with(&list, white);
        assert!(
            fills.contains(&Rect::new(140, 124, 2, 2)),
            "the first line rides above (the stack grows upward from \
             the bottom)"
        );
        assert!(
            fills.contains(&Rect::new(138, 136, 2, 2)),
            "the last line rides at the bottom margin"
        );
    }

    #[test]
    fn should_truncate_a_caption_line_at_the_box_width() {
        // 50 chars at the advance 8: the capacity = 300/8 = 37 chars;
        // the truncated line width 296 → centered x = 2; the first
        // glyph's left column rides (2, 136); no fill rides past the
        // box (the wrap shape rides a recorded refinement).
        let long = "H".repeat(50);
        let list = list_of_media_captions(
            "<video></video>",
            &[MediaDisplayState {
                id: 0,
                paused: true,
                current_time: 0.0,
                duration: Some(1.0),
            }],
            &[(0, long)],
        );
        let white = Color::new(255, 255, 255, 255);
        let fills = fills_with(&list, white);
        assert!(
            fills.contains(&Rect::new(2, 136, 2, 2)),
            "the truncated line rides centered at the box width"
        );
        assert!(
            fills.iter().all(|r| r.x < 300),
            "no caption fill rides past the box width"
        );
    }

    #[test]
    fn should_leave_the_audio_box_caption_free() {
        // The caption rides the `<video>` box's area; the audio box IS
        // the bar (no area) — the video-area gate drops the caption
        // (the white fills ride identical to the no-caption shape).
        let state = MediaDisplayState {
            id: 0,
            paused: true,
            current_time: 0.0,
            duration: Some(1.0),
        };
        let with_caption = list_of_media_captions(
            "<audio controls></audio>",
            &[state],
            &[(0, "Hi".to_owned())],
        );
        let without = list_of_media("<audio controls></audio>", &[state]);
        let white = Color::new(255, 255, 255, 255);
        assert_eq!(
            fills_with(&with_caption, white),
            fills_with(&without, white),
            "the audio box rides no caption (the video-area gate — the \
             audio box is the bar)"
        );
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

    /// Counts the fill ops with `color` in a list.
    fn fills_with(list: &DisplayList, color: Color) -> Vec<Rect> {
        list.ops()
            .iter()
            .filter_map(|op| match op {
                PaintOp::FillRect { rect, color: c } if *c == color => Some(*rect),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn should_paint_positioned_boxes_above_later_siblings() {
        // The absolute box is declared first, but CSS paint order puts
        // positioned boxes above in-flow content: the red fill must come
        // after the blue sibling's fill in the display list.
        let list = list_of(
            "<style>.a { position: absolute; top: 0; left: 0; width: 100px; \
             height: 10px; background: #f00 } \
             .b { margin-top: 5px; width: 100px; height: 20px; background: #00f }</style>\
             <div class=\"a\">A</div><div class=\"b\">B</div>",
        );
        let red = fills_with(&list, Color::new(255, 0, 0, 255));
        let blue = fills_with(&list, Color::new(0, 0, 255, 255));
        assert_eq!(
            red,
            vec![Rect::new(0, 0, 100, 10)],
            "the absolute box paints"
        );
        assert_eq!(
            blue,
            vec![Rect::new(0, 5, 100, 20)],
            "the sibling flows at the origin"
        );
        let red_index = list
            .ops()
            .iter()
            .position(|op| {
                matches!(op, PaintOp::FillRect { color, .. } if *color == Color::new(255, 0, 0, 255))
            })
            .expect("the red fill exists");
        let blue_index = list
            .ops()
            .iter()
            .position(|op| {
                matches!(op, PaintOp::FillRect { color, .. } if *color == Color::new(0, 0, 255, 255))
            })
            .expect("the blue fill exists");
        assert!(
            red_index > blue_index,
            "positioned boxes paint above in-flow content"
        );
    }

    #[test]
    fn should_paint_a_nested_positioned_box_once_with_its_outer() {
        // The inner absolute box anchors to the outer's padding box and
        // paints once — inside the outer's pass-2 paint, not as a second
        // top-level entry.
        let list = list_of(
            "<style>.o { position: absolute; top: 0; left: 0; width: 50px; \
             height: 50px; background: #0f0 } \
             .i { position: absolute; top: 2px; left: 2px; width: 10px; \
             height: 10px; background: #f00 }</style>\
             <div class=\"o\"><div class=\"i\">A</div></div>",
        );
        assert_eq!(
            fills_with(&list, Color::new(0, 255, 0, 255)),
            vec![Rect::new(0, 0, 50, 50)],
            "the outer paints once"
        );
        assert_eq!(
            fills_with(&list, Color::new(255, 0, 0, 255)),
            vec![Rect::new(2, 2, 10, 10)],
            "the inner anchors to the outer's padding box, once"
        );
    }

    #[test]
    fn should_route_focus_through_a_positioned_box() {
        // The focus ring rides the positioned box's pass-2 paint: the
        // path's remaining slice routes through the collected entry.
        let html = "<style>.a { position: absolute; top: 0; left: 0; \
             width: 100px; height: 20px }</style>\
             <div class=\"a\"><a href=\"basic.html\">AB</a></div>";
        let result = layout(html);
        // div.a (child 0) > inline (child 0) > segment 0 > run 0.
        let list = display_list(
            &result,
            &TEXT,
            Some(&[0, 0, 0, 0]),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert_eq!(
            ring_strips(&list).len(),
            4,
            "the ring paints around the run inside the positioned box"
        );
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
        let list = display_list(
            &result,
            &TEXT,
            Some(&ring_path()),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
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
        let list = display_list(&result, &TEXT, None, &BTreeMap::new(), None, &[], &[])
            .expect("the fixture font must rasterize");
        assert!(ring_strips(&list).is_empty(), "no ring without focus");
        // An invalid focus path (no such child) must not panic or paint.
        let invalid = display_list(
            &result,
            &TEXT,
            Some(&[0, 9, 0]),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            ring_strips(&invalid).is_empty(),
            "an invalid path paints no ring"
        );
        // A path ending at a block child (never a run) paints no ring.
        let truncated = display_list(&result, &TEXT, Some(&[0]), &BTreeMap::new(), None, &[], &[])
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
        let list = display_list(
            &result,
            &TEXT,
            Some(&[0, 0, 0, 1]),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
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
        let list = display_list(
            &result,
            &TEXT,
            Some(&[0, 0, 0, 0, 0]),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert_eq!(ring_strips(&list).len(), 4, "one fragment, four strips");
    }

    #[test]
    fn should_rasterize_the_focus_ring_pixels() {
        let result = layout(RING_HTML);
        let mut fb = Framebuffer::new(640, 360);
        display_list(
            &result,
            &TEXT,
            Some(&ring_path()),
            &BTreeMap::new(),
            None,
            &[],
            &[],
        )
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
        display_list(&result, &TEXT, None, &BTreeMap::new(), None, &[], &[])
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
        let list = display_list(&result, &TEXT, None, &toggles, None, &[], &[])
            .expect("the fixture font must rasterize");
        assert!(
            box_strips(&list).contains(&Rect::new(4, 4, 8, 8)),
            "toggled on over an unchecked seed"
        );
        let mut toggles = BTreeMap::new();
        toggles.insert(vec![0, 0, 0], false);
        let result = layout("<body><input type=\"checkbox\" checked></body>");
        let list = display_list(&result, &TEXT, None, &toggles, None, &[], &[])
            .expect("the fixture font must rasterize");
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
        let list = display_list(&result, &TEXT, None, &toggles, None, &[], &[])
            .expect("the fixture font must rasterize");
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

    #[test]
    fn should_paint_uniform_control_boxes_on_a_valueless_radio_row() {
        // The leg-31 artifact shape: a multi-box inline row of valueless
        // radios (the HTML default "on" placeholder). The row's fragment
        // coordinates carry f32 ULP dust around the clean pens
        // (10.999999 / 58.999996 for 11 / 59), and the per-edge floor
        // amplifies the dust into a 17 px box at a 1 px-shifted origin
        // with a jittered pen delta (24/23/25/24). The dust-tolerant
        // strip-snap (D130) keeps every box a uniform 16 px ring at the
        // row's uniform pen.
        let html = "<body><p>\
            <label><input type=\"radio\" name=\"rate\"> 1</label> \
            <label><input type=\"radio\" name=\"rate\"> 2</label> \
            <label><input type=\"radio\" name=\"rate\"> 3</label> \
            <label><input type=\"radio\" name=\"rate\"> 4</label> \
            <label><input type=\"radio\" name=\"rate\"> 5</label></p></body>";
        let list = list_of(html);
        let strips = box_strips(&list);
        // Each box paints four ring strips: the two width-16 strips
        // (top, bottom) carry the box origin; the two 1 px-wide strips
        // the sides. A dust-shifted box widens its strips (17) — the
        // artifact's shape.
        let wide: Vec<Rect> = strips.iter().copied().filter(|r| r.width == 16).collect();
        assert_eq!(
            wide.len(),
            10,
            "five boxes × two wide strips — every box is 16 px wide"
        );
        // The wide strips pair per box (top + bottom share the origin);
        // the five origins carry a uniform pen delta.
        let mut origins: Vec<i32> = wide.iter().map(|r| r.x).collect();
        origins.sort_unstable();
        origins.dedup();
        assert_eq!(origins.len(), 5, "five distinct box origins");
        let deltas: Vec<i32> = origins.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            deltas.windows(2).all(|d| d[0] == d[1]),
            "the pen delta is uniform (the artifact jittered 24/23/25/24): {deltas:?}"
        );
    }

    #[test]
    fn should_snap_an_edge_one_ulp_below_an_integer_up_to_it() {
        // D130: the layout's float arithmetic leaves coordinates one ULP
        // below the integers they represent (10.999999 for 11 — the
        // valueless-row fragments); the strip-snap treats the dust as
        // the integer it represents instead of flooring a pixel below.
        assert_eq!(
            snapped(RectF {
                x: 10.999999,
                y: 5.0,
                width: 16.0,
                height: 1.0
            }),
            Some(Rect::new(11, 5, 16, 1)),
            "the dusty left edge snaps up to 11; the width stays 16"
        );
    }

    #[test]
    fn should_snap_near_zero_negative_dust_up_to_zero() {
        // The absolute band floor (D130): near zero the ULP scale
        // vanishes, so a rect edge a hair below zero (the canvas-edge
        // dust) snaps to 0 instead of flooring to -1.
        assert_eq!(
            snapped(RectF {
                x: -0.0000009,
                y: 5.0,
                width: 16.0,
                height: 1.0
            }),
            Some(Rect::new(0, 5, 16, 1)),
            "the negative dust snaps up to 0"
        );
    }

    #[test]
    fn should_snap_a_truly_fractional_edge_as_before() {
        // The dust tolerance must not eat real fractions: 30.6 floors
        // to 30 (the valued-row pens floor cleanly today).
        assert_eq!(
            snapped(RectF {
                x: 30.6,
                y: 5.0,
                width: 16.0,
                height: 1.0
            }),
            Some(Rect::new(30, 5, 16, 1)),
            "a truly fractional edge floors as before"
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

    // --- Caret glyph (leg 33) -------------------------------------------------
    //
    // Geometry: a bare body's inline group sits at the origin; a text
    // input's value "AB" shapes to A (advance 8.0 px) + B (advance 9.6 px)
    // at 16 px em — baseline 12.8, the content area spans y 0..16 (the
    // font's ascent above, em height below, D39). The caret is a 1 px bar
    // at the caret offset's pen over the content area, in the focus-ring
    // chrome color; its routing mirrors the ring's (the focus path must
    // end exactly [segment, run] at an inline group, and the run must be
    // text-editable — fails closed like the editing seam).

    /// The v0 caret color (must match the implementation constant): the
    /// focus-ring chrome color.
    fn caret_color() -> Color {
        Color::new(0, 95, 204, 255)
    }

    /// The caret fixture: a text input showing "AB" at the body origin.
    const CARET_HTML: &str = "<body><input type=\"text\" value=\"AB\"></body>";
    /// The input run's path in [`CARET_HTML`].
    const CARET_PATH: [usize; 3] = [0, 0, 0];

    #[test]
    fn should_paint_a_caret_bar_at_the_caret_offset() {
        // Caret 0: the value's start — the bar sits at the group's left
        // edge (x 0), over the content area (y 0..16).
        let result = layout(CARET_HTML);
        let list = display_list(
            &result,
            &TEXT,
            Some(&CARET_PATH),
            &BTreeMap::new(),
            Some(0),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            list.ops().contains(&PaintOp::FillRect {
                rect: Rect::new(0, 0, 1, 16),
                color: caret_color(),
            }),
            "caret 0: {:?}",
            list.ops()
        );
        // Caret 1: between A and B — the bar sits at the A advance point
        // (8.0 px), one px wide. (The ring's right strip snaps to x 17,
        // so the two never collide at this position.)
        let list = display_list(
            &result,
            &TEXT,
            Some(&CARET_PATH),
            &BTreeMap::new(),
            Some(1),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            list.ops().contains(&PaintOp::FillRect {
                rect: Rect::new(8, 0, 1, 16),
                color: caret_color(),
            }),
            "caret 1: {:?}",
            list.ops()
        );
    }

    #[test]
    fn should_count_a_multibyte_character_as_one_caret_step() {
        // "äAB": ä advances 8.8 px; caret character 1 lands between ä and
        // A (byte 2, not byte 1) — the bar sits at the A pen (8.8 floors
        // to 8). The caret index counts characters, like FormState.
        let result = layout("<body><input type=\"text\" value=\"äAB\"></body>");
        let list = display_list(
            &result,
            &TEXT,
            Some(&CARET_PATH),
            &BTreeMap::new(),
            Some(1),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            list.ops().contains(&PaintOp::FillRect {
                rect: Rect::new(8, 0, 1, 16),
                color: caret_color(),
            }),
            "the caret after ä: {:?}",
            list.ops()
        );
    }

    #[test]
    fn should_paint_the_caret_inside_an_empty_controls_box() {
        // D45's box: the caret sits inside the 1 px ring (the box
        // fragment's interior), spanning the ring's inner height.
        let result = layout("<body><input></body>");
        let list = display_list(
            &result,
            &TEXT,
            Some(&CARET_PATH),
            &BTreeMap::new(),
            Some(0),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            list.ops().contains(&PaintOp::FillRect {
                rect: Rect::new(1, 1, 1, 14),
                color: caret_color(),
            }),
            "the caret inside the box: {:?}",
            list.ops()
        );
    }

    #[test]
    fn should_not_paint_a_caret_on_a_non_editable_focused_run() {
        // Fails closed like the editing seam: a focused link carries no
        // caret — the ring only.
        let result = layout(RING_HTML);
        let list = display_list(
            &result,
            &TEXT,
            Some(&ring_path()),
            &BTreeMap::new(),
            Some(0),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert_eq!(ring_strips(&list).len(), 4, "the ring only, no caret bar");
        // No focus: the caret is unrouted (the ring's routing gates it).
        let list = display_list(&result, &TEXT, None, &BTreeMap::new(), Some(0), &[], &[])
            .expect("the fixture font must rasterize");
        assert!(ring_strips(&list).is_empty(), "no focus: no caret");
        // An invalid focus path paints nothing either.
        let list = display_list(
            &result,
            &TEXT,
            Some(&[0, 9, 0]),
            &BTreeMap::new(),
            Some(0),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize");
        assert!(
            ring_strips(&list).is_empty(),
            "an invalid path paints nothing"
        );
    }

    #[test]
    fn should_rasterize_the_caret_pixels() {
        // The empty control's caret: no glyph ink anywhere, so the bar's
        // pixels are unambiguous — inside the ring at (1, 1, 1, 14).
        let result = layout("<body><input></body>");
        let mut fb = Framebuffer::new(640, 360);
        display_list(
            &result,
            &TEXT,
            Some(&CARET_PATH),
            &BTreeMap::new(),
            Some(0),
            &[],
            &[],
        )
        .expect("the fixture font must rasterize")
        .rasterize(&mut fb);
        let caret = caret_color();
        assert_eq!(fb.pixel(1, 8), Some(caret), "the caret bar inside the ring");
        // The box interior beside the bar stays the canvas.
        assert_eq!(fb.pixel(2, 8), Some(Color::WHITE));
        // The control box's own ring (black) still paints around it.
        assert_eq!(fb.pixel(80, 0), Some(Color::BLACK), "the box's top strip");
    }
}
