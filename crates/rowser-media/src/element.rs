//! The media element state model v0 — the Phase 5 opening spine.
//!
//! The pure, clock-free state machine every `<audio>`/`<video>` element
//! rides (plan §1 media floor; features.md M1's controls/seeking/loop/
//! mute/volume words at the state level): the playback posture, the
//! time/volume/mute/loop/rate surface, and the event vocabulary with a
//! drain seam (the D74/D75 tick-drain precedent).
//!
//! The model is synchronous and consumer-driven: the decoder/output leg
//! (a later Phase 5 slice — the D8/D9 locked choices) feeds [`MediaElement::note_metadata`]
//! and drives [`MediaElement::advance_time`]; the element decides the
//! posture transitions and the events. No decoding, no audio hardware, no
//! layout/paint, no realm surface in v0 — those ride the legs that land
//! them (the D96–D100 WebSocket-floor layering precedent: pure layers
//! first; the D136/D160 store-first precedent: the state layer lands
//! before its consumers).

/// The element kind — `<audio>` vs `<video>` (features.md M1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    /// An `<audio>` element.
    Audio,
    /// A `<video>` element.
    Video,
}

/// The playback posture of a media element (the HTML media element's
/// state, v0 subset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// No resource loaded yet — the initial posture.
    Unloaded,
    /// A resource is loading — set when [`MediaElement::set_src`] lands a
    /// source; the decoder/output leg notes the metadata via
    /// [`MediaElement::note_metadata`].
    Loading,
    /// Loaded and stopped at the current position — the posture `play()`
    /// leaves from.
    Paused,
    /// Playing — time advances via [`MediaElement::advance_time`].
    Playing,
    /// Playback reached the end without loop — `play()` restarts from
    /// zero; a seek before the end clears the posture.
    Ended,
}

/// One event the element emits (the v0 vocabulary — the browser event
/// names in the doc comments; the queue drains via
/// [`MediaElement::drain_events`]).
#[derive(Clone, Debug, PartialEq)]
pub enum MediaEvent {
    /// `loadstart` — a source was set and loading began.
    LoadStart,
    /// `loadedmetadata` — the metadata pass settled; the duration is
    /// known (`Some`) or confirmed unknown/streaming (`None`).
    LoadedMetadata {
        /// The duration in seconds, when known.
        duration: Option<f64>,
    },
    /// `play` — playback started (including the post-`Ended` restart).
    Play,
    /// `pause` — playback paused.
    Pause,
    /// `seeked` — a seek completed at the clamped position.
    Seeked {
        /// The position the element seeked to (seconds, clamped).
        time: f64,
    },
    /// `timeupdate` — playback advanced (the consumer-driven tick).
    TimeUpdate {
        /// The current position after the advance (seconds).
        time: f64,
    },
    /// `ended` — playback reached the end without loop.
    Ended,
}

/// The default volume — full (the browser shape).
const DEFAULT_VOLUME: f64 = 1.0;
/// The default playback rate — normal speed (the browser shape).
const DEFAULT_PLAYBACK_RATE: f64 = 1.0;

/// One media element's state (the Phase 5 spine — the pure state machine
/// the decoder/output/realm/controls legs ride).
///
/// # Examples
///
/// ```
/// use rowser_media::element::{MediaElement, MediaKind, PlaybackState};
///
/// let mut element = MediaElement::new(MediaKind::Audio);
/// element.set_src("tone.wav");
/// element.note_metadata(Some(2.0));
/// element.play();
/// element.advance_time(0.5);
///
/// assert_eq!(element.state(), PlaybackState::Playing);
/// assert_eq!(element.current_time(), 0.5);
/// ```
#[derive(Clone, Debug)]
pub struct MediaElement {
    kind: MediaKind,
    src: Option<String>,
    state: PlaybackState,
    current_time: f64,
    duration: Option<f64>,
    volume: f64,
    muted: bool,
    looping: bool,
    playback_rate: f64,
    autoplay: bool,
    events: Vec<MediaEvent>,
}

impl MediaElement {
    /// Creates an unloaded element of the given kind — the initial
    /// posture (no source, paused-at-zero, default volume/rate).
    pub fn new(kind: MediaKind) -> Self {
        Self {
            kind,
            src: None,
            state: PlaybackState::Unloaded,
            current_time: 0.0,
            duration: None,
            volume: DEFAULT_VOLUME,
            muted: false,
            looping: false,
            playback_rate: DEFAULT_PLAYBACK_RATE,
            autoplay: false,
            events: Vec::new(),
        }
    }

    /// The element kind (`<audio>` vs `<video>`).
    pub fn kind(&self) -> MediaKind {
        self.kind
    }

    /// The current source, when one is set.
    pub fn src(&self) -> Option<&str> {
        self.src.as_deref()
    }

    /// The playback posture.
    pub fn state(&self) -> PlaybackState {
        self.state
    }

    /// The current position in seconds.
    pub fn current_time(&self) -> f64 {
        self.current_time
    }

    /// The duration in seconds, when known (`None` — unknown/streaming).
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// The volume in `[0.0, 1.0]`.
    pub fn volume(&self) -> f64 {
        self.volume
    }

    /// Whether the element is muted.
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Whether the element loops at the end.
    pub fn is_looping(&self) -> bool {
        self.looping
    }

    /// The playback rate (positive, finite; default 1.0).
    pub fn playback_rate(&self) -> f64 {
        self.playback_rate
    }

    /// Whether the element autoplays once its metadata lands.
    pub fn is_autoplay(&self) -> bool {
        self.autoplay
    }

    /// Sets the source — the load shape: the position resets to zero,
    /// the duration becomes unknown, the posture enters [`PlaybackState::Loading`],
    /// and `loadstart` fires. Re-setting the source reloads (the browser
    /// shape — the load algorithm runs on every set).
    pub fn set_src(&mut self, src: impl Into<String>) {
        self.src = Some(src.into());
        self.current_time = 0.0;
        self.duration = None;
        self.state = PlaybackState::Loading;
        self.push_event(MediaEvent::LoadStart);
    }

    /// Notes the metadata pass — the decoder/output leg's seam (a later
    /// Phase 5 slice drives it). Only the [`PlaybackState::Loading`]
    /// posture accepts it (fail closed elsewhere — a late metadata note
    /// changes nothing). A negative or non-finite duration rides as
    /// unknown (`None` — the streaming shape); `loadedmetadata` fires;
    /// when autoplay is set, playback starts immediately (the browser
    /// shape — `play` rides right after).
    pub fn note_metadata(&mut self, duration: Option<f64>) {
        if self.state != PlaybackState::Loading {
            return;
        }
        let duration = duration.filter(|d| d.is_finite() && *d >= 0.0);
        self.duration = duration;
        self.state = PlaybackState::Paused;
        self.push_event(MediaEvent::LoadedMetadata { duration });
        if self.autoplay {
            self.play();
        }
    }

    /// Starts playback — from [`PlaybackState::Paused`] directly; from
    /// [`PlaybackState::Ended`] the position restarts at zero (the
    /// browser shape). No-op while [`PlaybackState::Unloaded`]/
    /// [`PlaybackState::Loading`] (the play-while-loading intent is a
    /// recorded refinement) and while already playing (no duplicate
    /// `play` — the browser shape).
    pub fn play(&mut self) {
        match self.state {
            PlaybackState::Unloaded | PlaybackState::Loading | PlaybackState::Playing => {}
            PlaybackState::Paused => {
                self.state = PlaybackState::Playing;
                self.push_event(MediaEvent::Play);
            }
            PlaybackState::Ended => {
                self.current_time = 0.0;
                self.state = PlaybackState::Playing;
                self.push_event(MediaEvent::Play);
            }
        }
    }

    /// Pauses playback — only from [`PlaybackState::Playing`] (a paused
    /// element fires no `pause`; the browser shape).
    pub fn pause(&mut self) {
        if self.state == PlaybackState::Playing {
            self.state = PlaybackState::Paused;
            self.push_event(MediaEvent::Pause);
        }
    }

    /// Seeks to `time` (seconds), clamped to `[0.0, duration]` when the
    /// duration is known (an unknown duration clamps at zero only — the
    /// streaming shape); `seeked` fires at the clamped position. The
    /// [`PlaybackState::Unloaded`] posture ignores the seek (fail
    /// closed). Seeking before the end clears the [`PlaybackState::Ended`]
    /// posture (back to [`PlaybackState::Paused`]); seeking does not
    /// trigger the end handling (the advance seam owns it — recorded
    /// refinement).
    pub fn seek(&mut self, time: f64) {
        if !time.is_finite() || self.state == PlaybackState::Unloaded {
            return;
        }
        let target = match self.duration {
            Some(duration) => time.clamp(0.0, duration),
            None => time.max(0.0),
        };
        self.current_time = target;
        if self.state == PlaybackState::Ended {
            self.state = match self.duration {
                Some(duration) if target >= duration => PlaybackState::Ended,
                _ => PlaybackState::Paused,
            };
        }
        self.push_event(MediaEvent::Seeked { time: target });
    }

    /// Advances playback by `delta` seconds (scaled by the playback
    /// rate) — the consumer-driven tick (the decoder/output leg drives
    /// it; the realm/controls legs ride the same seam). Only the
    /// [`PlaybackState::Playing`] posture advances; a non-positive or
    /// non-finite delta is ignored. `timeupdate` fires at the new
    /// position; when the duration is known and the position reaches it,
    /// the element either restarts at zero (loop — no `ended`) or enters
    /// [`PlaybackState::Ended`] and fires `ended` (the browser shape).
    pub fn advance_time(&mut self, delta: f64) {
        if self.state != PlaybackState::Playing {
            return;
        }
        if !delta.is_finite() || delta <= 0.0 {
            return;
        }
        self.current_time += delta * self.playback_rate;
        self.push_event(MediaEvent::TimeUpdate {
            time: self.current_time,
        });
        if let Some(duration) = self.duration
            && self.current_time >= duration
        {
            if self.looping {
                self.current_time = 0.0;
            } else {
                self.current_time = duration;
                self.state = PlaybackState::Ended;
                self.push_event(MediaEvent::Ended);
            }
        }
    }

    /// Sets the volume — clamped to `[0.0, 1.0]`; a non-finite value is
    /// ignored (fail closed). No `volumechange` event in v0 (recorded
    /// refinement).
    pub fn set_volume(&mut self, volume: f64) {
        if !volume.is_finite() {
            return;
        }
        self.volume = volume.clamp(0.0, 1.0);
    }

    /// Sets the mute posture. No event in v0 (recorded refinement).
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// Sets the loop posture — the end restarts at zero instead of
    /// firing `ended`.
    pub fn set_loop(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// Sets the playback rate — positive and finite only (fail closed:
    /// an invalid rate keeps the previous value). No `ratechange` event
    /// in v0 (recorded refinement).
    pub fn set_playback_rate(&mut self, rate: f64) {
        if rate.is_finite() && rate > 0.0 {
            self.playback_rate = rate;
        }
    }

    /// Sets the autoplay posture — the metadata seam starts playback
    /// immediately when set.
    pub fn set_autoplay(&mut self, autoplay: bool) {
        self.autoplay = autoplay;
    }

    /// Takes the pending events (the D74/D75 drain precedent — the
    /// consumer drives the queue; an empty drain is the normal shape).
    pub fn drain_events(&mut self) -> Vec<MediaEvent> {
        std::mem::take(&mut self.events)
    }

    fn push_event(&mut self, event: MediaEvent) {
        self.events.push(event);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn audio() -> MediaElement {
        MediaElement::new(MediaKind::Audio)
    }

    fn paused_audio() -> MediaElement {
        let mut el = audio();
        el.set_src("tone.wav");
        el.note_metadata(Some(3.0));
        el.drain_events();
        el
    }

    fn playing_audio() -> MediaElement {
        let mut el = paused_audio();
        el.play();
        el.drain_events();
        el
    }

    fn ended_audio() -> MediaElement {
        let mut el = playing_audio();
        el.advance_time(3.0);
        el.drain_events();
        el
    }

    #[test]
    fn should_start_unloaded_when_constructed() {
        let mut el = audio();
        assert_eq!(el.kind(), MediaKind::Audio);
        assert_eq!(el.state(), PlaybackState::Unloaded);
        assert_eq!(el.src(), None);
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.duration(), None);
        assert_eq!(el.volume(), 1.0);
        assert_eq!(el.playback_rate(), 1.0);
        assert!(!el.is_muted());
        assert!(!el.is_looping());
        assert!(!el.is_autoplay());
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_fire_loadstart_and_enter_loading_when_src_set() {
        let mut el = audio();
        el.set_src("tone.wav");
        assert_eq!(el.state(), PlaybackState::Loading);
        assert_eq!(el.src(), Some("tone.wav"));
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.duration(), None);
        assert_eq!(el.drain_events(), vec![MediaEvent::LoadStart]);
    }

    #[test]
    fn should_enter_paused_and_fire_loadedmetadata_when_metadata_noted() {
        let mut el = audio();
        el.set_src("tone.wav");
        el.note_metadata(Some(3.0));
        assert_eq!(el.state(), PlaybackState::Paused);
        assert_eq!(el.duration(), Some(3.0));
        assert_eq!(
            el.drain_events(),
            vec![
                MediaEvent::LoadStart,
                MediaEvent::LoadedMetadata {
                    duration: Some(3.0)
                },
            ]
        );
    }

    #[test]
    fn should_treat_negative_duration_as_unknown_when_metadata_noted() {
        let mut el = audio();
        el.set_src("tone.wav");
        el.note_metadata(Some(-1.0));
        assert_eq!(el.duration(), None);
        assert_eq!(el.state(), PlaybackState::Paused);
    }

    #[test]
    fn should_treat_non_finite_duration_as_unknown_when_metadata_noted() {
        let mut el = audio();
        el.set_src("tone.wav");
        el.note_metadata(Some(f64::NAN));
        assert_eq!(el.duration(), None);
        assert_eq!(el.state(), PlaybackState::Paused);
    }

    #[test]
    fn should_ignore_metadata_when_not_loading() {
        let mut el = paused_audio();
        el.note_metadata(Some(5.0));
        assert_eq!(el.duration(), Some(3.0));
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_autoplay_when_metadata_noted_and_autoplay_set() {
        let mut el = audio();
        el.set_autoplay(true);
        el.set_src("tone.wav");
        el.note_metadata(Some(3.0));
        assert_eq!(el.state(), PlaybackState::Playing);
        assert_eq!(
            el.drain_events(),
            vec![
                MediaEvent::LoadStart,
                MediaEvent::LoadedMetadata {
                    duration: Some(3.0)
                },
                MediaEvent::Play,
            ]
        );
    }

    #[test]
    fn should_play_and_fire_play_when_play_called_from_paused() {
        let mut el = paused_audio();
        el.play();
        assert_eq!(el.state(), PlaybackState::Playing);
        assert_eq!(el.drain_events(), vec![MediaEvent::Play]);
    }

    #[test]
    fn should_not_re_fire_play_when_play_called_while_playing() {
        let mut el = playing_audio();
        el.play();
        assert_eq!(el.state(), PlaybackState::Playing);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_ignore_play_when_unloaded() {
        let mut el = audio();
        el.play();
        assert_eq!(el.state(), PlaybackState::Unloaded);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_restart_from_zero_when_play_called_after_ended() {
        let mut el = ended_audio();
        assert_eq!(el.current_time(), 3.0);
        el.play();
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.state(), PlaybackState::Playing);
        assert_eq!(el.drain_events(), vec![MediaEvent::Play]);
    }

    #[test]
    fn should_fire_pause_when_pause_called_while_playing() {
        let mut el = playing_audio();
        el.pause();
        assert_eq!(el.state(), PlaybackState::Paused);
        assert_eq!(el.drain_events(), vec![MediaEvent::Pause]);
    }

    #[test]
    fn should_not_fire_pause_when_already_paused() {
        let mut el = paused_audio();
        el.pause();
        assert_eq!(el.state(), PlaybackState::Paused);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_clamp_seek_below_zero_and_fire_seeked() {
        let mut el = paused_audio();
        el.seek(-2.0);
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.drain_events(), vec![MediaEvent::Seeked { time: 0.0 }]);
    }

    #[test]
    fn should_clamp_seek_to_duration_when_known() {
        let mut el = paused_audio();
        el.seek(10.0);
        assert_eq!(el.current_time(), 3.0);
        assert_eq!(el.drain_events(), vec![MediaEvent::Seeked { time: 3.0 }]);
    }

    #[test]
    fn should_ignore_seek_when_unloaded() {
        let mut el = audio();
        el.seek(1.0);
        assert_eq!(el.current_time(), 0.0);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_clear_ended_posture_when_seek_before_end() {
        let mut el = ended_audio();
        el.seek(1.0);
        assert_eq!(el.state(), PlaybackState::Paused);
        assert_eq!(el.current_time(), 1.0);
    }

    #[test]
    fn should_advance_time_and_fire_timeupdate_when_playing() {
        let mut el = playing_audio();
        el.advance_time(0.5);
        assert_eq!(el.current_time(), 0.5);
        assert_eq!(
            el.drain_events(),
            vec![MediaEvent::TimeUpdate { time: 0.5 }]
        );
    }

    #[test]
    fn should_not_advance_time_when_paused() {
        let mut el = paused_audio();
        el.advance_time(0.5);
        assert_eq!(el.current_time(), 0.0);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_ignore_non_positive_advance() {
        let mut el = playing_audio();
        el.advance_time(0.0);
        el.advance_time(-1.0);
        assert_eq!(el.current_time(), 0.0);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_scale_advance_by_playback_rate() {
        let mut el = playing_audio();
        el.set_playback_rate(2.0);
        el.advance_time(0.5);
        assert_eq!(el.current_time(), 1.0);
    }

    #[test]
    fn should_ignore_invalid_playback_rate() {
        let mut el = playing_audio();
        el.set_playback_rate(0.0);
        assert_eq!(el.playback_rate(), 1.0);
        el.set_playback_rate(-1.0);
        assert_eq!(el.playback_rate(), 1.0);
        el.set_playback_rate(f64::NAN);
        assert_eq!(el.playback_rate(), 1.0);
        el.set_playback_rate(1.5);
        assert_eq!(el.playback_rate(), 1.5);
    }

    #[test]
    fn should_fire_ended_when_advance_reaches_duration_without_loop() {
        let mut el = playing_audio();
        el.advance_time(3.0);
        assert_eq!(el.current_time(), 3.0);
        assert_eq!(el.state(), PlaybackState::Ended);
        assert_eq!(
            el.drain_events(),
            vec![MediaEvent::TimeUpdate { time: 3.0 }, MediaEvent::Ended]
        );
    }

    #[test]
    fn should_restart_at_zero_when_advance_reaches_duration_with_loop() {
        let mut el = playing_audio();
        el.set_loop(true);
        el.advance_time(3.0);
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.state(), PlaybackState::Playing);
        assert_eq!(
            el.drain_events(),
            vec![MediaEvent::TimeUpdate { time: 3.0 }]
        );
    }

    #[test]
    fn should_clamp_volume_when_set() {
        let mut el = audio();
        el.set_volume(2.0);
        assert_eq!(el.volume(), 1.0);
        el.set_volume(-1.0);
        assert_eq!(el.volume(), 0.0);
        el.set_volume(0.5);
        assert_eq!(el.volume(), 0.5);
    }

    #[test]
    fn should_ignore_non_finite_volume() {
        let mut el = audio();
        el.set_volume(f64::NAN);
        assert_eq!(el.volume(), 1.0);
    }

    #[test]
    fn should_toggle_mute_and_loop() {
        let mut el = audio();
        el.set_muted(true);
        assert!(el.is_muted());
        el.set_loop(true);
        assert!(el.is_looping());
        el.set_muted(false);
        el.set_loop(false);
        assert!(!el.is_muted());
        assert!(!el.is_looping());
    }

    #[test]
    fn should_drain_events_in_order_and_empty_the_queue() {
        let mut el = audio();
        el.set_src("tone.wav");
        el.note_metadata(Some(3.0));
        el.play();
        let events = el.drain_events();
        assert_eq!(events.len(), 3);
        assert!(el.drain_events().is_empty());
    }

    #[test]
    fn should_reset_time_and_duration_when_src_replaced() {
        let mut el = playing_audio();
        el.advance_time(1.0);
        el.drain_events();
        el.set_src("other.wav");
        assert_eq!(el.current_time(), 0.0);
        assert_eq!(el.duration(), None);
        assert_eq!(el.state(), PlaybackState::Loading);
        assert_eq!(el.drain_events(), vec![MediaEvent::LoadStart]);
    }
}
