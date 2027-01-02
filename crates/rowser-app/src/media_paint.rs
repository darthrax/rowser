//! The media controls layer (the D177 media rendering leg + the D178
//! interaction leg): the `<video>`/`<audio>` box chrome the display-list
//! glue rides — the video area placeholder, the controls bar (the
//! play/pause glyph + the progress track/fill + the time text), over the
//! realm's display states (the D177 read seam) — and the hit geometry
//! the windowed click path rides (the D178 interaction slice): the
//! shared track/zone rects + the controls-target resolution + the
//! innermost media-box walk.
//!
//! The geometry is the v0 design set (recorded in D177): the controls bar
//! rides the band's 28 px height aesthetic; the play triangle is a
//! scanline approximation (the [`crate::chrome`] arrow precedent — the
//! display list carries fills, not paths); the time text rides the
//! from-scratch band glyph font at scale 2 (the D158 surface — printable
//! ASCII coverage; the band never rides the headless gate references, so
//! the glyph surface stays free of the D28 hermetic policy). The hit
//! geometry rides the same constants (the single source — [`track_rect`]/
//! [`button_zone_rect`/`time_text_width`] serve the paint and the hit;
//! the zones are half-open — the D159 row-seam posture).
//!
//! The colors are the v0 design set: the video area rides the browser
//! placeholder black; the bar rides the dark band's 40,40,40; the track
//! rides a mid gray; the glyph/fill/text ride white.
//!
//! Leg 181 (D189) added the captions layer: the active `<track>` cue's
//! text rides the video area's bottom (the bottom-centered line stack —
//! the band-glyph surface at [`GLYPH_SCALE`], the D158 precedent); the
//! [`active_caption_text`] selection + the [`push_caption`] geometry are
//! the D189 design set.

use rowser_layout::{LaidBox, LaidChild, MediaBox, RectF};
use rowser_media::webvtt::WebVttCue;
use rowser_render::{Color, DisplayList, PaintOp, Rect};
use rowser_script::MediaDisplayState;

use crate::band_font::{self, NOTDEF};
use crate::page::push_snapped;

/// The controls bar height in px (the band's 28 px aesthetic — the D177
/// design value; the layout's audio-bar default rides the same number).
const BAR_HEIGHT: f32 = 28.0;
/// The bar's inner padding (left/right/bottom margins of the chrome).
const BAR_PAD: f32 = 4.0;
/// The play/pause button zone's width in px (the nav-button precedent).
const BUTTON_ZONE: f32 = 20.0;
/// The gap between the bar's chrome columns.
const CONTROL_GAP: f32 = 4.0;
/// The progress track's height in px.
const TRACK_HEIGHT: f32 = 6.0;
/// The band glyph scale the time text rides (the D158 surface — the
/// omnibox rides the same scale).
const GLYPH_SCALE: u32 = 2;
/// The caption text's bottom margin in px (the D189 design set — the v0
/// geometry is the design set, the D177 precedent).
const CAPTION_MARGIN: i32 = 4;
/// The line gap in grid px between two caption lines (the D189 design
/// set — the line pitch rides `(GLYPH_HEIGHT + gap) x GLYPH_SCALE`).
const CAPTION_LINE_GAP_GRID: u32 = 1;

/// The video area placeholder (the browser's pre-frame black).
const VIDEO_AREA: Color = Color::new(0, 0, 0, 255);
/// The controls bar's fill (the dark band's color).
const BAR_COLOR: Color = Color::new(40, 40, 40, 255);
/// The progress track's fill.
const TRACK_COLOR: Color = Color::new(100, 100, 100, 255);
/// The glyph/progress/time-text ink.
const INK: Color = Color::new(255, 255, 255, 255);

/// Paints one media box (the display-list glue's media hook): the video
/// area placeholder over the border box (`<video>` only — the audio box
/// is the bar), then the controls bar when the element carries `controls`
/// (the play/pause glyph + the progress track/fill + the time text). The
/// generic box paint (background/border/children) does not ride a media
/// box — the media chrome stands in for it (the fallback content does not
/// paint in v0 — a recorded refinement).
///
/// `state` is the element's realm display state ([`MediaDisplayState`]);
/// `None` rides the default state (paused, zero position, unknown
/// duration — the pre-feed shape).
///
/// `caption` carries the active caption text (the D189 display seat):
/// a video box paints it over the video area's bottom; an audio box
/// (the bar-only shape) rides no caption (the video-area gate).
pub(crate) fn paint_media_box(
    list: &mut DisplayList,
    laid: &LaidBox,
    state: Option<&MediaDisplayState>,
    caption: Option<&str>,
) {
    let Some(media) = &laid.media else {
        return;
    };
    let is_video = media.tag == "video";
    let (paused, current_time, duration) = match state {
        Some(state) => (state.paused, state.current_time, state.duration),
        None => (true, 0.0, None),
    };
    let border = laid.border_box;
    if is_video {
        push_snapped(list, border, VIDEO_AREA);
        if let Some(caption) = caption {
            push_caption(list, border, media.controls, caption);
        }
    }
    if !media.controls {
        return;
    }
    let bar = bar_rect(border, is_video);
    push_snapped(list, bar, BAR_COLOR);
    // The glyph/track/text work rides integer px (the band glyph grid);
    // the v0 geometry is integral by design (the bar/zone/gap constants).
    let bx = bar.x.floor() as i32;
    let by = bar.y.floor() as i32;
    let bw = bar.width.floor() as i32;
    let zone_x = bx + BAR_PAD as i32;
    if paused {
        push_play_triangle(list, zone_x, by);
    } else {
        push_pause_bars(list, zone_x, by);
    }
    let text = format_time_range(current_time, duration);
    let text_w = time_text_width(current_time, duration);
    let text_x = bx + bw - BAR_PAD as i32 - text_w;
    let text_y = by + (BAR_HEIGHT as i32 - band_font::GLYPH_HEIGHT as i32 * GLYPH_SCALE as i32) / 2;
    push_band_text(list, text_x, text_y, &text, INK);
    // The track geometry rides the shared [`track_rect`] — the hit
    // resolution (the D178 leg) rides the same rect.
    if let Some(track) = track_rect(border, is_video, text_w) {
        push_fill(
            list,
            track.x,
            track.y,
            track.width as i32,
            track.height as i32,
            TRACK_COLOR,
        );
        let progress = progress_width(track.width as f32, current_time, duration);
        if progress >= 1.0 {
            push_fill(
                list,
                track.x,
                track.y,
                progress.floor() as i32,
                track.height as i32,
                INK,
            );
        }
    }
}

/// The formatted time text's width in px — the shared format-width
/// computation: the paint rides it for the text fill's placement and the
/// hit geometry rides it for the track's right edge (the single source —
/// the two cannot drift).
pub(crate) fn time_text_width(current_time: f64, duration: Option<f64>) -> i32 {
    format_time_range(current_time, duration).chars().count() as i32
        * band_font::advance(GLYPH_SCALE) as i32
}

/// The progress track's rect (the shared geometry — the paint rides the
/// fills and the hit rides the zone): between the button zone and the
/// time text with the control gaps, at the bar's middle rows. `None`
/// when the width floors at zero (a too-narrow box — the text + the gaps
/// + the zone eat the bar).
pub(crate) fn track_rect(border_box: RectF, is_video: bool, text_w: i32) -> Option<Rect> {
    let bar = bar_rect(border_box, is_video);
    let bx = bar.x.floor() as i32;
    let by = bar.y.floor() as i32;
    let bw = bar.width.floor() as i32;
    let track_x = bx + BAR_PAD as i32 + BUTTON_ZONE as i32 + CONTROL_GAP as i32;
    let track_w = bx + bw - CONTROL_GAP as i32 - text_w - CONTROL_GAP as i32 - track_x;
    if track_w <= 0 {
        return None;
    }
    let track_y = by + (BAR_HEIGHT as i32 - TRACK_HEIGHT as i32) / 2;
    Some(Rect::new(
        track_x,
        track_y,
        track_w as u32,
        TRACK_HEIGHT as i32 as u32,
    ))
}

/// The play/pause button zone's rect (the hit geometry — the paint rides
/// the same zone for the glyph): the bar's left padding + the zone width,
/// over the bar's full (clamped) height.
fn button_zone_rect(border_box: RectF, is_video: bool) -> Rect {
    let bar = bar_rect(border_box, is_video);
    let bx = bar.x.floor() as i32;
    let by = bar.y.floor() as i32;
    Rect::new(
        bx + BAR_PAD as i32,
        by,
        BUTTON_ZONE as i32 as u32,
        bar.height.floor() as i32 as u32,
    )
}

/// The controls-bar interaction target a point inside a media box
/// resolves onto (the D178 hit slice + the D183 refinement): the button
/// zone toggles play/pause, the track seeks, and — the D183 refinement —
/// the `<video>` box's area above the controls bar rides the
/// click-to-toggle shape (the browser's click-a-video posture). The bar's
/// gaps carry no target (the D178 v0 posture stands).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MediaControlTarget {
    /// The play/pause button zone.
    PlayButton,
    /// The progress track — the point's fraction of the track width
    /// (`[0.0, 1.0]`, the clamped seek position).
    Track(f64),
    /// The `<video>` box's area above the controls bar (the D183
    /// refinement — the click-to-toggle shape; the audio box IS the bar,
    /// so no area rides).
    VideoArea,
}

/// Resolves the point onto a controls target (the D178 hit slice + the
/// D183 refinement): `None` when the element carries no controls, the
/// point misses the border box, or the point rides the bar's gaps /
/// outside the track. The `<video>` area above the bar rides the
/// [`MediaControlTarget::VideoArea`] shape (the D183 refinement). The
/// geometry rides the shared [`track_rect`]/[`button_zone_rect`]/
/// [`bar_rect`] (the paint's text width shapes the track's right edge —
/// the caller rides [`time_text_width`]). The zones are half-open (the
/// D159 row-seam posture — the right/bottom edges exclude).
pub(crate) fn media_control_target_at(
    border_box: RectF,
    is_video: bool,
    controls: bool,
    text_w: i32,
    x: f32,
    y: f32,
) -> Option<MediaControlTarget> {
    if !controls || !point_in_rect_f(border_box, x, y) {
        return None;
    }
    if point_in_rect(button_zone_rect(border_box, is_video), x, y) {
        return Some(MediaControlTarget::PlayButton);
    }
    if let Some(track) = track_rect(border_box, is_video, text_w)
        && point_in_rect(track, x, y)
    {
        let fraction = ((x - track.x as f32) / track.width as f32).clamp(0.0, 1.0);
        return Some(MediaControlTarget::Track(fraction as f64));
    }
    // The video area (the D183 refinement): a `<video>` box's rows above
    // the controls bar ride the click-to-toggle shape. The bar spans the
    // box's full width, so a point inside the border box but outside the
    // bar rect rides the area above it. The audio box IS the bar — no
    // area rides (the `is_video` gate).
    if is_video && !point_in_rect_f(bar_rect(border_box, is_video), x, y) {
        return Some(MediaControlTarget::VideoArea);
    }
    None
}

/// One media box hit (the D178 box walk's record): the media identity +
/// the box's absolute border box.
pub(crate) struct MediaBoxHit<'a> {
    /// The media identity (the D60 parser-id key + the tag + the
    /// controls flag).
    pub media: &'a MediaBox,
    /// The box's absolute border box.
    pub border_box: RectF,
}

/// Finds the innermost media box whose border box contains the point
/// (the D178 hit slice's box walk): the media boxes are block boxes (the
/// inline groups carry no media identity — the D177 display defaults),
/// so the walk rides the block children; descendants ride first (the
/// innermost wins — a nested media box rides over its ancestor). `None`
/// when no media box contains the point.
pub(crate) fn media_box_at<'a>(root: &'a LaidBox, x: f32, y: f32) -> Option<MediaBoxHit<'a>> {
    for child in &root.children {
        if let LaidChild::Block(block) = child
            && let Some(hit) = media_box_at(block, x, y)
        {
            return Some(hit);
        }
    }
    let media = root.media.as_ref()?;
    if point_in_rect_f(root.border_box, x, y) {
        Some(MediaBoxHit {
            media,
            border_box: root.border_box,
        })
    } else {
        None
    }
}

/// Whether a point lies within a float rect (half-open — the D159
/// row-seam posture: the right/bottom edges exclude).
fn point_in_rect_f(rect: RectF, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// Whether a point lies within an integer rect (half-open — the D159
/// row-seam posture; the f64 arithmetic never overflows the u32 sizes).
fn point_in_rect(rect: Rect, x: f32, y: f32) -> bool {
    let (x0, y0) = (rect.x as f64, rect.y as f64);
    let (x, y) = (x as f64, y as f64);
    x >= x0 && x < x0 + rect.width as f64 && y >= y0 && y < y0 + rect.height as f64
}

/// The controls bar's rect: the video box's bottom [`BAR_HEIGHT`] strip
/// (clamped into a shorter box) or the whole audio box.
pub(crate) fn bar_rect(border_box: RectF, is_video: bool) -> RectF {
    if !is_video {
        return border_box;
    }
    let height = BAR_HEIGHT.min(border_box.height.max(0.0));
    RectF {
        x: border_box.x,
        y: border_box.y + border_box.height - height,
        width: border_box.width,
        height,
    }
}

/// The progress fill's width in px: the time fraction of the track
/// width, clamped to `[0, track_width]`; an unknown (or zero) duration
/// rides no fill (the streaming shape — the D168 posture).
pub(crate) fn progress_width(track_width: f32, current: f64, duration: Option<f64>) -> f32 {
    match duration {
        Some(duration) if duration.is_finite() && duration > 0.0 => {
            let fraction = current.clamp(0.0, duration) / duration;
            (fraction * track_width as f64) as f32
        }
        _ => 0.0,
    }
}

/// Formats a position as `m:ss` (the minutes ride unpadded; the seconds
/// zero-pad to two). A non-finite or negative position floors at zero;
/// v0 carries no hour component (a recorded refinement).
pub(crate) fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_owned();
    }
    let minutes = (seconds / 60.0).floor() as u64;
    let secs = (seconds % 60.0).floor() as u64;
    format!("{minutes}:{secs:02}")
}

/// Formats the controls' time range: `current / duration`, an unknown
/// duration riding the `--:--` shape.
pub(crate) fn format_time_range(current: f64, duration: Option<f64>) -> String {
    match duration {
        Some(duration) => format!("{} / {}", format_time(current), format_time(duration)),
        None => format!("{} / --:--", format_time(current)),
    }
}

/// Pushes the play triangle: the scanline approximation (the D157 arrow
/// precedent — the display list carries fills, not paths): the left edge
/// rides the button zone's inset, the apex rides the zone's middle row.
fn push_play_triangle(list: &mut DisplayList, zone_x: i32, bar_y: i32) {
    let x0 = zone_x + 5;
    let y_top = bar_y + 8;
    for row in 0..12_i32 {
        let taper = 1.0 - (row as f32 - 6.0).abs() / 6.0;
        let width = (10.0 * taper).ceil() as i32;
        if width > 0 {
            push_fill(list, x0, y_top + row, width, 1, INK);
        }
    }
}

/// Pushes the pause glyph: two vertical bars centred in the button zone.
fn push_pause_bars(list: &mut DisplayList, zone_x: i32, bar_y: i32) {
    for offset in [6, 11] {
        push_fill(list, zone_x + offset, bar_y + 8, 3, 12, INK);
    }
}

/// Pushes `text` as band-glyph fills (the D158 surface at
/// [`GLYPH_SCALE`]): one fill per set grid cell; an unmapped character
/// rides the `.notdef` hollow box (the D158 visible-shape posture).
fn push_band_text(list: &mut DisplayList, x: i32, y: i32, text: &str, color: Color) {
    let advance = band_font::advance(GLYPH_SCALE) as i32;
    let scale = GLYPH_SCALE as i32;
    for (index, c) in text.chars().enumerate() {
        let glyph = band_font::glyph_for(c).unwrap_or(NOTDEF);
        let gx = x + index as i32 * advance;
        for (row, mask) in glyph.iter().enumerate() {
            for column in 0..3_i32 {
                if mask & (1u8 << column) != 0 {
                    push_fill(
                        list,
                        gx + column * scale,
                        y + row as i32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }
}

/// Pushes one integer fill op.
fn push_fill(list: &mut DisplayList, x: i32, y: i32, width: i32, height: i32, color: Color) {
    if width > 0 && height > 0 {
        list.push(PaintOp::FillRect {
            rect: Rect::new(x, y, width as u32, height as u32),
            color,
        });
    }
}

/// The active caption's text at `current_time` (the D189 selection
/// shape): the first cue whose `[start, end)` window contains the
/// position — the start boundary rides inclusive, the end boundary
/// exclusive (the half-open posture); the first match wins on overlapping
/// windows (the v0 shape — the default/srclang/kind selection rides a
/// recorded refinement). `None` outside every window, on an empty cue
/// list, or on a non-finite position.
pub(crate) fn active_caption_text(cues: &[WebVttCue], current_time: f64) -> Option<&str> {
    cues.iter()
        .find(|cue| cue.start <= current_time && current_time < cue.end)
        .map(|cue| cue.text.as_str())
}

/// Pushes one caption's lines over the video area (the D189 design
/// set): the lines stack upward from the area's bottom (the last line
/// rides the bottom margin); each line centers within the area's width
/// and truncates at the box's character capacity (the wrap/clip shapes
/// ride recorded refinements); empty lines skip (the v0 shape). The
/// glyphs ride the D158 band-glyph surface at [`GLYPH_SCALE`] — the
/// same surface + ink as the controls bar's text.
fn push_caption(list: &mut DisplayList, border: RectF, controls: bool, text: &str) {
    // The caption area: the border box, minus the bar when controls
    // ride (the caption stacks over the video area, never over the bar).
    let area_x = border.x.floor() as i32;
    let area_y = border.y.floor() as i32;
    let area_w = border.width.floor() as i32;
    let area_bottom = if controls {
        bar_rect(border, true).y.floor() as i32
    } else {
        (border.y + border.height).floor() as i32
    };
    let area_h = area_bottom - area_y;
    if area_w <= 0 || area_h <= 0 {
        return;
    }
    let lines: Vec<&str> = text.split('\n').filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return;
    }
    let advance = band_font::advance(GLYPH_SCALE) as i32;
    let max_chars = area_w / advance;
    if advance <= 0 || max_chars <= 0 {
        return;
    }
    let line_height = (band_font::GLYPH_HEIGHT + CAPTION_LINE_GAP_GRID) as i32 * GLYPH_SCALE as i32;
    let glyph_height = band_font::GLYPH_HEIGHT as i32 * GLYPH_SCALE as i32;
    // The last line's top: the area's bottom minus the margin minus the
    // glyph height; the stack grows upward one line pitch per line.
    let last_top = area_bottom - CAPTION_MARGIN - glyph_height;
    let count = lines.len() as i32;
    for (index, line) in lines.iter().enumerate() {
        let y = last_top - (count - 1 - index as i32) * line_height;
        if y < area_y {
            // The line does not fit above the area — drop it (the v0
            // shape: the overflow clips at the area's top).
            continue;
        }
        let truncated: String = line.chars().take(max_chars as usize).collect();
        let line_w = truncated.chars().count() as i32 * advance;
        let x = area_x + (area_w - line_w) / 2;
        push_band_text(list, x, y, &truncated, INK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_layout::BoxStyle;

    #[test]
    fn should_format_a_position_as_minutes_and_zero_padded_seconds() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(3.0), "0:03");
        assert_eq!(format_time(75.4), "1:15", "the seconds floor");
        assert_eq!(format_time(600.0), "10:00");
        assert_eq!(
            format_time(3661.0),
            "61:01",
            "no hour component rides in v0 (a recorded refinement)"
        );
        assert_eq!(
            format_time(-5.0),
            "0:00",
            "a negative position floors at zero"
        );
        assert_eq!(
            format_time(f64::NAN),
            "0:00",
            "a non-finite position rides the zero shape"
        );
    }

    #[test]
    fn should_format_the_time_range_with_an_unknown_duration_dash() {
        assert_eq!(format_time_range(3.0, Some(12.0)), "0:03 / 0:12");
        assert_eq!(
            format_time_range(0.0, None),
            "0:00 / --:--",
            "an unknown duration rides the dash shape"
        );
    }

    #[test]
    fn should_place_the_video_bar_at_the_box_bottom_and_the_audio_bar_over_the_whole_box() {
        let video = RectF {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 150.0,
        };
        let bar = bar_rect(video, true);
        assert_eq!(
            (bar.x, bar.y, bar.width, bar.height),
            (0.0, 122.0, 300.0, 28.0),
            "the video bar rides the box's bottom 28 px"
        );
        let audio = RectF {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 28.0,
        };
        let bar = bar_rect(audio, false);
        assert_eq!(
            (bar.x, bar.y, bar.width, bar.height),
            (10.0, 20.0, 300.0, 28.0),
            "the audio bar is the whole box"
        );
        // A video box shorter than the bar clamps the bar into the box.
        let short = RectF {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 20.0,
        };
        let bar = bar_rect(short, true);
        assert_eq!(
            (bar.y, bar.height),
            (0.0, 20.0),
            "the bar clamps into a short video box"
        );
    }

    #[test]
    fn should_scale_the_progress_fill_by_the_time_fraction() {
        assert_eq!(progress_width(100.0, 5.0, Some(10.0)), 50.0);
        assert_eq!(progress_width(176.0, 0.0, Some(10.0)), 0.0);
        assert_eq!(
            progress_width(100.0, 15.0, Some(10.0)),
            100.0,
            "a position past the duration clamps at full"
        );
        assert_eq!(
            progress_width(100.0, -5.0, Some(10.0)),
            0.0,
            "a negative position clamps at zero"
        );
        assert_eq!(
            progress_width(100.0, 5.0, None),
            0.0,
            "an unknown duration rides no fill (the streaming shape)"
        );
        assert_eq!(
            progress_width(100.0, 5.0, Some(0.0)),
            0.0,
            "a zero duration never divides"
        );
    }

    #[test]
    fn should_share_the_time_text_width_between_the_paint_and_the_hit() {
        // "0:03 / 0:12" rides 11 characters; the scale-2 glyph advance
        // shapes the shared width the paint's text fill and the hit's
        // track right edge ride.
        let advance = band_font::advance(GLYPH_SCALE) as i32;
        assert_eq!(time_text_width(3.0, Some(12.0)), 11 * advance);
        assert_eq!(
            time_text_width(0.0, None),
            12 * advance,
            "the unknown duration's dash shape rides one character more"
        );
    }

    #[test]
    fn should_place_the_track_between_the_button_zone_and_the_time_text() {
        // The 300x150 video box (the D177 design set): the track rides
        // between the button zone + gap and the time text + gap, at the
        // bar's middle rows.
        let video = RectF {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 150.0,
        };
        // track_x = 4 + 20 + 4 = 28; track_w = 300 - 4 - 88 - 4 - 28 = 176;
        // track_y = 122 + (28 - 6) / 2 = 133.
        let track = track_rect(video, true, 88).expect("the 300 px box rides the track");
        assert_eq!(
            (track.x, track.y, track.width, track.height),
            (28, 133, 176, 6)
        );
        assert!(
            track_rect(video, true, 264).is_none(),
            "a degenerate track width floors at zero (the text + the gaps \
             + the zone eat the bar)"
        );
    }

    #[test]
    fn should_resolve_the_button_zone_and_the_track_zones() {
        let video = RectF {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 150.0,
        };
        // The button zone: [4, 24) x [122, 150) — the half-open rows.
        assert_eq!(
            media_control_target_at(video, true, true, 88, 10.0, 130.0),
            Some(MediaControlTarget::PlayButton)
        );
        // The track: [28, 204) x [133, 139) — the click's fraction.
        assert_eq!(
            media_control_target_at(video, true, true, 88, 116.0, 135.0),
            Some(MediaControlTarget::Track(0.5)),
            "the 176 px track's midpoint rides the half fraction"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 28.0, 133.0),
            Some(MediaControlTarget::Track(0.0)),
            "the track's left edge rides the zero fraction"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 150.0, 60.0),
            Some(MediaControlTarget::VideoArea),
            "the video area above the bar rides the click-to-toggle target (the D183 refinement)"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 26.0, 135.0),
            None,
            "the zone-track gap rides no target"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 204.0, 135.0),
            None,
            "the half-open right edge misses"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 400.0, 135.0),
            None,
            "a point outside the box misses"
        );
        assert_eq!(
            media_control_target_at(video, true, false, 88, 10.0, 130.0),
            None,
            "no controls rides no target"
        );
        // The half-open boundary (the D159 row-seam posture): the area's
        // last row (y = 121) rides above the bar (the bar starts at
        // y = 122 — `bar_rect`'s bottom edge excludes), so it resolves to
        // the area target; the bar's first row (y = 122) rides the bar's
        // gap (past the zone's x-band, above the track's y-band), not the
        // area.
        assert_eq!(
            media_control_target_at(video, true, true, 88, 150.0, 121.0),
            Some(MediaControlTarget::VideoArea),
            "the area's last row (above the half-open bar) rides the area target"
        );
        assert_eq!(
            media_control_target_at(video, true, true, 88, 150.0, 122.0),
            None,
            "the bar's first row rides the bar's gap (past the zone, above \
             the track), not the area"
        );
    }

    #[test]
    fn should_resolve_the_audio_bar_over_the_whole_box() {
        // The audio box (300x28 with controls): the bar is the whole box
        // — the zone/track geometry rides the same constants at the box's
        // origin.
        let audio = RectF {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 28.0,
        };
        // zone_x = 10 + 4 = 14: the zone [14, 34) x [20, 48).
        assert_eq!(
            media_control_target_at(audio, false, true, 88, 20.0, 30.0),
            Some(MediaControlTarget::PlayButton)
        );
        // track_x = 14 + 20 + 4 = 38; track_w = 10 + 300 - 4 - 88 - 4 - 38 = 176;
        // track_y = 20 + 11 = 31: the track [38, 214) x [31, 37).
        assert_eq!(
            media_control_target_at(audio, false, true, 88, 126.0, 33.0),
            Some(MediaControlTarget::Track(0.5))
        );
        // The audio box IS the bar — no area rides above it, so a point
        // in the box's gap never resolves to the video-area target (the
        // `is_video` gate + the bar-equals-box geometry). (100, 25) rides
        // the bar's rows above the track (track_y = 31) and past the
        // zone's right edge (zone_x = 34) — the gap.
        assert_eq!(
            media_control_target_at(audio, false, true, 88, 100.0, 25.0),
            None,
            "the audio box's gap rides no target (the area shape is video-only)"
        );
    }

    #[test]
    fn should_find_the_innermost_media_box_at_the_point() {
        // The nested shape: the parent video box (0,0,300,150) carries a
        // child media box (50,50,100,50) — the innermost box wins.
        let child = LaidBox {
            style: BoxStyle::default(),
            border_box: RectF {
                x: 50.0,
                y: 50.0,
                width: 100.0,
                height: 50.0,
            },
            children: vec![],
            media: Some(MediaBox {
                index: 7,
                tag: "audio".to_owned(),
                controls: true,
            }),
        };
        let root = LaidBox {
            style: BoxStyle::default(),
            border_box: RectF {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 150.0,
            },
            children: vec![LaidChild::Block(child)],
            media: Some(MediaBox {
                index: 3,
                tag: "video".to_owned(),
                controls: true,
            }),
        };
        let hit = media_box_at(&root, 80.0, 60.0).expect("the inner box contains the point");
        assert_eq!(hit.media.index, 7, "the innermost media box wins");
        let hit = media_box_at(&root, 250.0, 100.0).expect("the parent contains the far point");
        assert_eq!(hit.media.index, 3);
        assert!(
            media_box_at(&root, 400.0, 100.0).is_none(),
            "a point outside the box misses"
        );
        // A non-media box rides no hit (the walk's None shape).
        let plain = LaidBox {
            style: BoxStyle::default(),
            border_box: RectF {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 150.0,
            },
            children: vec![],
            media: None,
        };
        assert!(media_box_at(&plain, 100.0, 100.0).is_none());
    }

    #[test]
    fn should_select_the_active_cue_by_the_half_open_window() {
        // The D189 selection shape: the cue whose [start, end) window
        // contains the position rides (the start boundary inclusive,
        // the end boundary exclusive — the half-open posture); the
        // first match wins on overlapping windows (the v0 shape).
        use rowser_media::webvtt::WebVttCue;
        let cues = vec![
            WebVttCue {
                id: None,
                start: 0.0,
                end: 1.0,
                text: "First".to_owned(),
            },
            WebVttCue {
                id: None,
                start: 1.5,
                end: 2.0,
                text: "Second".to_owned(),
            },
        ];
        assert_eq!(
            active_caption_text(&cues, 0.0),
            Some("First"),
            "the start boundary rides inclusive"
        );
        assert_eq!(active_caption_text(&cues, 0.5), Some("First"));
        assert_eq!(
            active_caption_text(&cues, 1.0),
            None,
            "the end boundary rides exclusive"
        );
        assert_eq!(
            active_caption_text(&cues, 1.25),
            None,
            "between the cues' windows no caption rides"
        );
        assert_eq!(active_caption_text(&cues, 1.75), Some("Second"));
        assert_eq!(
            active_caption_text(&cues, 2.0),
            None,
            "past the last cue's window rides no caption"
        );
        assert_eq!(
            active_caption_text(&[], 0.5),
            None,
            "an empty cue list rides no caption"
        );
        let overlap = vec![
            WebVttCue {
                id: None,
                start: 0.0,
                end: 2.0,
                text: "First".to_owned(),
            },
            WebVttCue {
                id: None,
                start: 0.5,
                end: 1.0,
                text: "Second".to_owned(),
            },
        ];
        assert_eq!(
            active_caption_text(&overlap, 0.75),
            Some("First"),
            "the first match wins on overlapping windows (the v0 shape)"
        );
    }
}
