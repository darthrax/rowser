//! The media controls paint layer (the D177 media rendering leg): the
//! `<video>`/`<audio>` box chrome the display-list glue rides — the video
//! area placeholder, the controls bar (the play/pause glyph + the
//! progress track/fill + the time text), over the realm's display states
//! (the D177 read seam).
//!
//! The geometry is the v0 design set (recorded in D177): the controls bar
//! rides the band's 28 px height aesthetic; the play triangle is a
//! scanline approximation (the [`crate::chrome`] arrow precedent — the
//! display list carries fills, not paths); the time text rides the
//! from-scratch band glyph font at scale 2 (the D158 surface — printable
//! ASCII coverage; the band never rides the headless gate references, so
//! the glyph surface stays free of the D28 hermetic policy).
//!
//! The colors are the v0 design set: the video area rides the browser
//! placeholder black; the bar rides the dark band's 40,40,40; the track
//! rides a mid gray; the glyph/fill/text ride white.

use rowser_layout::{LaidBox, RectF};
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
pub(crate) fn paint_media_box(
    list: &mut DisplayList,
    laid: &LaidBox,
    state: Option<&MediaDisplayState>,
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
    let text_w = text.chars().count() as i32 * band_font::advance(GLYPH_SCALE) as i32;
    let text_x = bx + bw - BAR_PAD as i32 - text_w;
    let text_y = by + (BAR_HEIGHT as i32 - band_font::GLYPH_HEIGHT as i32 * GLYPH_SCALE as i32) / 2;
    push_band_text(list, text_x, text_y, &text, INK);
    let track_x = zone_x + BUTTON_ZONE as i32 + CONTROL_GAP as i32;
    let track_w = bx + bw - CONTROL_GAP as i32 - text_w - CONTROL_GAP as i32 - track_x;
    if track_w > 0 {
        let track_y = by + (BAR_HEIGHT as i32 - TRACK_HEIGHT as i32) / 2;
        push_fill(
            list,
            track_x,
            track_y,
            track_w,
            TRACK_HEIGHT as i32,
            TRACK_COLOR,
        );
        let progress = progress_width(track_w as f32, current_time, duration);
        if progress >= 1.0 {
            push_fill(
                list,
                track_x,
                track_y,
                progress.floor() as i32,
                TRACK_HEIGHT as i32,
                INK,
            );
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
