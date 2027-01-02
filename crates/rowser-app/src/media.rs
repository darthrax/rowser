//! The media host wiring v0 (leg 165 — the Phase 5 host-wiring leg,
//! D173): the app-side seam that closes the D172 gap — the realm surface
//! existed but nothing drove a load. The windowed tick's discovery pass
//! reads the realm's media elements (the D172 load-intent discovery
//! seam); the clock pass advances the playing postures over the tick
//! delta; the load pass drives each pending load through the Phase 5
//! layers (the D169 source classification + the D170 resource loader —
//! the client-less `data:`/`file:` bands ride the windowless posture +
//! the D171 pipeline dispatch) and feeds the decoder duration back
//! through the D172 metadata seam (autoplay starts playback at the feed
//! — the D167 shape).
//!
//! The fail-closed posture rides the recorded no-error-posture shape: a
//! failed drive reports and the element stays in the loading posture;
//! the per-index drive record stops the tick from re-driving a failed
//! source every pass (a settled record's identical source rides a
//! re-set — the D167 re-set reloads). The record + the clock base are
//! window-level state that dies with the realm swap (the D100
//! ws_sessions precedent — the reset rides the three realm-restart
//! sites; the per-tab survival rides a recorded refinement).
//! Report-and-continue (the D26 posture): every failing step reports and
//! the window survives.
//!
//! The mediatype seam rides (D174): the http(s) band carries the
//! response's `Content-Type` verbatim and the `file:` band defaults the
//! mediatype from the path's extension (the D8/D9 media-floor table —
//! unknown extensions fail closed `None`). The v0 dispatch opens the
//! WAV family + the WebM container family (D193): the `bench/video.html`
//! `test.webm` shape reaches the dispatch as `video/webm` and demuxes
//! its container metadata (the duration + the track records) — the
//! cluster payload walk + the codec decoders ride later legs.
//!
//! The captions host fetch rides (leg 180 — the D188 slice): the tick's
//! track pass reads the D187 discovery seam, drives every paired track's
//! source through the D170 loader + the D186 WebVTT parser, and stores
//! the cue list paired with the media element through the element-map id
//! (the D189 token — reshaped from the D188 which-th token at the
//! display seat; [`MediaHostState::track_cue_records`] — the display
//! leg's read seam). Orphan tracks ride the recorded ignore posture; the
//! fetch-once gate ([`MediaHostState::should_drive_track`]) stops the
//! re-fetch.

use std::fmt;

use rowser_media::element::MediaKind;
use rowser_media::output::AudioSink;
use rowser_media::pipeline::{MediaPipeline, MediaPipelineError, PcmPayload};
use rowser_media::source::{MediaSource, MediaSourceError};
use rowser_media::webvtt::{WebVtt, WebVttCue, WebVttError};
use rowser_net::{Client, Url};
use rowser_script::{MediaLoadIntent, MediaTrackIntent, TrackCueFeed};
use rowser_shell::{MediaLoadError, load_media_resource};

/// Why one pending media load could not be driven (the tick's
/// report-and-continue posture rides the shape — the D26 class).
#[derive(Debug)]
pub enum MediaDriveError {
    /// The source classification failed (the D169 taxonomy rides).
    Source(MediaSourceError),
    /// The resource could not be loaded (the D170 taxonomy rides).
    Load(MediaLoadError),
    /// The resource could not be opened on the decoder dispatch (the
    /// D171 taxonomy rides).
    Pipeline(MediaPipelineError),
}

impl fmt::Display for MediaDriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(err) => write!(f, "the media source could not be classified: {err}"),
            Self::Load(err) => write!(f, "the media resource could not be loaded: {err}"),
            Self::Pipeline(err) => write!(f, "the media resource could not be opened: {err}"),
        }
    }
}

impl std::error::Error for MediaDriveError {}

/// One index's drive record (the re-drive gate): the source last driven
/// and whether the drive settled (the posture left the loading gate). A
/// failed record's identical source does not re-drive (the fail-closed
/// posture keeps the loading gate — the tick would otherwise re-drive
/// every pass); a settled record's identical source rides a re-set (the
/// D167 re-set reloads — the browser shape).
#[derive(Debug)]
struct DriveRecord {
    src: String,
    settled: bool,
}

/// Why one pending track fetch could not be driven (the tick's
/// report-and-continue posture rides the shape — the D26 class; the
/// [`MediaDriveError`] sibling for the track pass).
#[derive(Debug)]
pub enum TrackFetchError {
    /// The source classification failed (the D169 taxonomy rides).
    Source(MediaSourceError),
    /// The resource could not be loaded (the D170 taxonomy rides).
    Load(MediaLoadError),
    /// The resource could not be parsed as WebVTT (the D186 taxonomy
    /// rides).
    Parse(WebVttError),
}

impl fmt::Display for TrackFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(err) => {
                write!(f, "the track source could not be classified: {err}")
            }
            Self::Load(err) => write!(f, "the track resource could not be loaded: {err}"),
            Self::Parse(err) => write!(f, "the track resource could not be parsed: {err}"),
        }
    }
}

impl std::error::Error for TrackFetchError {}

// --- the D195 audio output seat ------------------------------------------

/// The prime lookahead in seconds (the D195 seat): the sink's queue
/// covers this much media ahead of the playhead — the 0.5 s constant
/// rides the 100 ms wake cadence with margin (the recorded v0 shape;
/// the sample-accurate output sync rides a later leg).
const OUTPUT_LOOKAHEAD_SECONDS: f64 = 0.5;

/// One element's decoded-PCM playback record (the D195 output seat's
/// host store, keyed by the element's tree-order index — the
/// [`MediaHostState::track_cues`] sibling's shape): the payload + the
/// output-state bookkeeping the push decision rides.
#[derive(Debug)]
pub(crate) struct PcmRecord {
    /// The decoded payload (the pipeline's [`PcmPayload`] view — the
    /// WAV family at v0; the WebM codec decoders ride later legs).
    pub payload: PcmPayload,
    /// The last observed element position in seconds (the
    /// discontinuity detection's base — the clock pass's advance
    /// expression mirrors it: `last_time + delta × rate`).
    pub last_time: f64,
    /// The queue frontier in payload frames (the push's end index —
    /// the samples up to here ride the sink's queue).
    pub queued_end_frames: usize,
    /// Whether the last tick observed the element playing (the
    /// transition bands pair against it).
    pub was_playing: bool,
}

/// The output seat's per-element push decision (the D195 pure core —
/// the window's tick rides it over the sink):
///
/// - [`OutputAction::Push`] — the frame window to push (the payload
///   sample indices — the caller scales by the gain + writes through
///   the sink; `flush_first` rides the transition bands — the queued
///   audio drops before the push).
/// - [`OutputAction::Flush`] — the pause/unload band: the queued audio
///   drops once (the browser's pause-cut shape).
/// - [`OutputAction::Idle`] — nothing to do (the ended band lets the
///   queue drain — the device plays the tail out; the rate gate + the
///   empty-payload band ride).
#[derive(Debug)]
pub(crate) enum OutputAction {
    /// Push the payload window `[start_sample, end_sample)` at the
    /// gain (the flush-first band drops the queue before the push).
    Push {
        /// Whether the sink's queue drops before the push (the
        /// transition bands — the fresh/wrap/jump positions).
        flush_first: bool,
        /// The window's start payload sample index (inclusive).
        start_sample: usize,
        /// The window's end payload sample index (exclusive).
        end_sample: usize,
        /// The element's gain (the muted posture rides 0.0; the
        /// volume rides clamped to `[0, 1]`; a tampered non-finite
        /// volume rides the 1.0 default — the init posture).
        gain: f32,
    },
    /// The queued audio drops once (the pause/unload band).
    Flush,
    /// Nothing to do (the ended drain / the rate gate / the empty
    /// payload / the covered queue).
    Idle,
}

/// The output seat's decision (the D195 pure core): given the record's
/// state + the fresh element posture + the tick's delta, the action the
/// window's tick rides over the sink. The bands:
///
/// - **Non-playing** — the pause/unload postures flush once (the
///   browser's cut shape); the ended posture lets the queue drain (the
///   device plays the tail out — the queue never rides past the media
///   end: the push windows clamp to the payload). The bookkeeping
///   resets (the restart re-primes).
/// - **Rate gate** — the v0 seat plays at the normal rate only (the
///   time-stretching output rides a later leg — recorded); the stale
///   `last_time` re-primes the seat when the rate returns.
/// - **Discontinuity** — the observed position must match the clock
///   pass's advance (`last_time + delta × rate` — the same expression
///   the D167 seam rides); any other motion (the seek setter, the loop
///   wrap, the re-load) is a transition: the queue drops + the seat
///   re-primes at the fresh position (the lookahead window).
/// - **Steady** — the queue keeps covering the lookahead ahead of the
///   playhead (the push window `[queued_end, pos + lookahead)`).
pub(crate) fn output_action(
    record: &mut PcmRecord,
    intent: &MediaLoadIntent,
    delta_seconds: f64,
) -> OutputAction {
    if intent.state != "playing" {
        let was_playing = record.was_playing;
        record.was_playing = false;
        record.queued_end_frames = 0;
        record.last_time = intent.current_time;
        if was_playing && intent.state != "ended" {
            return OutputAction::Flush;
        }
        return OutputAction::Idle;
    }
    // The v0 normal-rate gate (the time-stretching output rides a
    // later leg — the recorded refinement; the stale `last_time`
    // re-primes the seat when the rate returns to normal).
    if intent.playback_rate != 1.0 {
        return OutputAction::Idle;
    }
    let channels = usize::from(record.payload.channels);
    let frame_count = record.payload.samples.len() / channels;
    if frame_count == 0 {
        return OutputAction::Idle;
    }
    let current_time = if intent.current_time.is_finite() {
        intent.current_time
    } else {
        0.0
    };
    let sample_rate = f64::from(record.payload.sample_rate);
    let pos = (current_time * sample_rate).clamp(0.0, frame_count as f64) as usize;
    let lookahead_frames = (OUTPUT_LOOKAHEAD_SECONDS * sample_rate) as usize;
    // The discontinuity gate: the clock pass advanced the position by
    // `delta × rate` (the D167 expression — the same operands, the
    // bit-identical result); any larger motion is a seek/loop/re-load.
    // The epsilon rides half a frame (the rounding band).
    let expected_time = record.last_time + delta_seconds * intent.playback_rate;
    let epsilon = 0.5 / sample_rate;
    let discontinuity = (current_time - expected_time).abs() > epsilon;
    let gain = if intent.muted {
        0.0
    } else if intent.volume.is_finite() {
        (intent.volume as f32).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let prior_was_playing = record.was_playing;
    record.last_time = current_time;
    record.was_playing = true;
    if !prior_was_playing || discontinuity {
        // The transition band: the queue drops + the seat re-primes at
        // the fresh position (the lookahead window).
        let end = (pos + lookahead_frames).min(frame_count);
        record.queued_end_frames = end;
        return OutputAction::Push {
            flush_first: true,
            start_sample: pos * channels,
            end_sample: end * channels,
            gain,
        };
    }
    // The steady band: the queue keeps covering the lookahead ahead of
    // the playhead (the push window `[queued_end, pos + lookahead)`).
    let target = (pos + lookahead_frames).min(frame_count);
    if target <= record.queued_end_frames {
        return OutputAction::Idle;
    }
    let start = record.queued_end_frames;
    record.queued_end_frames = target;
    OutputAction::Push {
        flush_first: false,
        start_sample: start * channels,
        end_sample: target * channels,
        gain,
    }
}

/// One paired track's fetched caption record (the leg-180 cue store's
/// entry, reshaped at leg 181 — the D189 display seat): the media
/// element's element-map id (the D189 pairing token — the identity space
/// the display leg pairs against; the D188 which-th token gave way at
/// the store) + the source as fetched (the gate's identity token) + the
/// parsed cue list (the D186 parser's output — the display leg consumes
/// it).
#[derive(Debug)]
pub struct TrackCueRecord {
    /// The nearest media ancestor's element-map id (the D189 pairing —
    /// the D60 identity space the display read + the layout/hit
    /// identities pair against).
    pub media_id: usize,
    /// The track source as fetched (the fetch-once gate's identity).
    // The provenance field — no reader rides it yet (the D188 shape
    // carried it; the recorded refinement class).
    #[allow(dead_code)] // the provenance field — no reader rides it yet
    pub src: String,
    /// The parsed cue list (the D186 parser's output — the display leg's
    /// payload).
    pub cues: Vec<WebVttCue>,
}

/// The per-realm media host state (the D100 window-level-state precedent:
/// the record + the clock base die with the realm swap — the reset rides
/// the three realm-restart sites; the per-tab survival rides a recorded
/// refinement).
#[derive(Debug, Default)]
pub struct MediaHostState {
    /// The drive records keyed by the tree-order index (sparse — the
    /// `None` slots fill on demand).
    records: Vec<Option<DriveRecord>>,
    /// The track fetch gate keyed by the track's tree-order index (the
    /// leg-180 fetch-once gate — the `records` sibling's shape, but the
    /// identical source never re-drives: the track surface is
    /// getter-only, so a source change rides a realm restart or a DOM
    /// mutation that shifts the indices — either way the gate's identity
    /// rides the src).
    track_gate: Vec<Option<String>>,
    /// The fetched cue records keyed by the track's tree-order index
    /// (sparse — the `None` slots fill on a successful fetch; a failed
    /// fetch leaves the slot empty — the gate stays claimed).
    track_cues: Vec<Option<TrackCueRecord>>,
    /// The decoded-PCM playback records keyed by the media element's
    /// tree-order index (the D195 output seat's store — sparse; the
    /// `None` slots are the undecoded/WebM bands or a cleared re-load).
    pcm: Vec<Option<PcmRecord>>,
    /// The last tick's realm-clock value (the clock delta's base).
    clock_ms: u64,
    /// Whether the last tick observed a playing element (the D178
    /// playback-cadence flag: the loop's wake re-arms + the repaint
    /// ride it — the tick's fresh posture read at its end sets it; the
    /// realm-restart reset clears it with the rest). Crate-visible: the
    /// window's tick writes it, the wake read + the pins observe it.
    pub(crate) playing: bool,
}

impl MediaHostState {
    /// Builds the empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// The realm-restart reset (the D100 ws_sessions posture extends).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The clock delta in seconds over the explicit realm-clock value,
    /// advancing the base (the tick rides it every pass — a delta before
    /// the base saturates at zero: the realm restart never jumps the
    /// clock).
    pub fn clock_delta_seconds(&mut self, elapsed_ms: u64) -> f64 {
        let delta_ms = elapsed_ms.saturating_sub(self.clock_ms);
        self.clock_ms = elapsed_ms;
        delta_ms as f64 / 1000.0
    }

    /// Whether the intent's pending source should be driven now (the
    /// posture + re-drive gate): a fresh or changed source claims the
    /// record; a settled record's identical source rides a re-set; a
    /// failed record's identical source does not re-drive.
    pub fn should_drive(&mut self, which: usize, src: &str) -> bool {
        self.records.resize_with(which + 1, || None);
        let slot = &mut self.records[which];
        match slot {
            None => {
                *slot = Some(DriveRecord {
                    src: src.to_owned(),
                    settled: false,
                });
                true
            }
            Some(record) if record.src == src => {
                if record.settled {
                    record.settled = false;
                    true
                } else {
                    false
                }
            }
            Some(record) => {
                record.src = src.to_owned();
                record.settled = false;
                true
            }
        }
    }

    /// Marks the record settled (the drive + the feed both succeeded —
    /// the posture left the loading gate).
    pub fn note_settled(&mut self, which: usize) {
        if let Some(Some(record)) = self.records.get_mut(which) {
            record.settled = true;
        }
    }

    /// Whether the track's source should be fetched now (the leg-180
    /// fetch-once gate): a fresh or changed source claims the gate; the
    /// identical source never re-drives — a failed fetch does not retry
    /// within the realm's lifetime (the D173 failed-record posture's
    /// sibling; the track surface is getter-only, so a source change
    /// rides a realm restart or a DOM mutation that shifts the indices).
    pub fn should_drive_track(&mut self, track_which: usize, src: &str) -> bool {
        self.track_gate.resize_with(track_which + 1, || None);
        let claim = match &self.track_gate[track_which] {
            None => true,
            Some(previous) if previous == src => false,
            Some(_) => true,
        };
        if claim {
            self.track_gate[track_which] = Some(src.to_owned());
        }
        claim
    }

    /// Stores one track's fetched cue record (the drive + the parse both
    /// succeeded — the gate stays claimed; the identical source does not
    /// re-fetch).
    pub fn note_track_cues(&mut self, track_which: usize, record: TrackCueRecord) {
        self.track_cues.resize_with(track_which + 1, || None);
        self.track_cues[track_which] = Some(record);
    }

    /// The fetched cue records (the display leg's read seam — indexed by
    /// the track's tree-order position; the `None` slots are unfetched or
    /// failed tracks).
    pub fn track_cue_records(&self) -> &[Option<TrackCueRecord>] {
        &self.track_cues
    }

    /// Stores one element's decoded-PCM record (the D195 output seat —
    /// the load pass's success band rides it; the bookkeeping resets —
    /// the fresh payload starts at zero with no queued audio).
    pub fn note_pcm(&mut self, which: usize, payload: PcmPayload) {
        self.pcm.resize_with(which + 1, || None);
        self.pcm[which] = Some(PcmRecord {
            payload,
            last_time: 0.0,
            queued_end_frames: 0,
            was_playing: false,
        });
    }

    /// Stops one element's output seat (the load pass's re-load band —
    /// the D195 shape): the slot clears (the new payload replaces it on
    /// a successful drive); the result reports whether the record was
    /// playing (the caller flushes the sink — the previous resource's
    /// queued audio must not ride the new load).
    pub fn stop_output(&mut self, which: usize) -> bool {
        match self.pcm.get_mut(which) {
            Some(Some(record)) => {
                let was_playing = record.was_playing;
                record.was_playing = false;
                record.queued_end_frames = 0;
                self.pcm[which] = None;
                was_playing
            }
            _ => false,
        }
    }

    /// The mutable PCM record of one element (the D195 output pass's
    /// read/write seam — `None` when the element carries no decoded
    /// payload: the WebM band, the failed load, or the cleared re-load).
    pub fn pcm_record_mut(&mut self, which: usize) -> Option<&mut PcmRecord> {
        self.pcm.resize_with(which + 1, || None);
        self.pcm[which].as_mut()
    }
}

/// The drive outcome of one pending load (the D195 reshape): the decoder
/// duration for the metadata feed + the decoded PCM payload for the
/// output seat (`None` — the WebM family at v0: the codec decoders ride
/// later legs per the D193/D194 recorded maps).
#[derive(Debug)]
pub struct MediaDriveOutcome {
    /// The decoder duration (`None` — the unknown-duration streaming
    /// shape; the D171 metadata seam consumes it).
    pub duration: Option<f64>,
    /// The decoded PCM payload (the D195 output seat's payload — the
    /// WAV family at v0).
    pub pcm: Option<PcmPayload>,
}

/// Drives one pending load intent through the Phase 5 layers: the D169
/// classification + the D170 resource load (the client-less shape rides
/// the `data:`/`file:` bands) + the D171 pipeline dispatch. The `Ok`
/// result carries the decoder duration for the metadata feed + the
/// decoded PCM payload for the output seat; every failure rides
/// [`MediaDriveError`] (the element stays in the loading posture — the
/// recorded no-error-posture shape).
pub fn drive_load(
    intent: &MediaLoadIntent,
    base: Option<&Url>,
    client: Option<&mut Client>,
    now_ms: u64,
) -> Result<MediaDriveOutcome, MediaDriveError> {
    let src = intent.src.as_deref().unwrap_or_default();
    let source = MediaSource::parse(src).map_err(MediaDriveError::Source)?;
    let resource =
        load_media_resource(&source, base, client, now_ms).map_err(MediaDriveError::Load)?;
    let kind = if intent.kind.eq_ignore_ascii_case("video") {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    let mut pipeline = MediaPipeline::new(kind);
    pipeline
        .load(src, &resource.bytes, resource.media_type.as_deref())
        .map_err(MediaDriveError::Pipeline)?;
    Ok(MediaDriveOutcome {
        duration: pipeline.element().duration(),
        pcm: pipeline.opened_pcm(),
    })
}

/// Opens the window's audio output sink (the D195 seat — the production
/// windowed entry rides it at construction): every failure shape
/// degrades honestly (the report + `None` — the tick's output pass rides
/// no sink; the element clock still advances — the D26 posture).
pub fn open_default_sink() -> Option<Box<dyn AudioSink>> {
    match rowser_media::output::CpalSink::open_default() {
        Ok(sink) => Some(Box::new(sink)),
        Err(err) => {
            eprintln!(
                "rowser-app: the audio output seat could not open ({err}) — \
                 playback degrades to silence (the element clock still rides)"
            );
            None
        }
    }
}

/// Maps one fetched cue list onto the realm-feed payload (the D191
/// host-feed seam's shape): the D186 parser's records cross the realm
/// boundary as plain primitives (the D56 hidden-state discipline — no
/// media-crate type crosses the seam).
pub fn track_cue_feeds(cues: &[WebVttCue]) -> Vec<TrackCueFeed> {
    cues.iter()
        .map(|cue| TrackCueFeed {
            start: cue.start,
            end: cue.end,
            text: cue.text.clone(),
            id: cue.id.clone(),
        })
        .collect()
}

/// Drives one paired track's source through the captions layers: the
/// D169 classification + the D170 resource load (the document-base
/// resolution + the http(s)/file fetch — the client-less `data:`/`file:`
/// bands ride) + the D186 WebVTT parse. The `Ok` result is the parsed
/// cue list for the store ([`MediaHostState::note_track_cues`]) and the
/// realm feed ([`track_cue_feeds`] → `JsEngine::media_note_track_cues`);
/// every failure rides [`TrackFetchError`] (the tick reports and the
/// store stays empty for the track — the recorded no-retry posture). The
/// mediatype gate never rides the track pass (the parser is the honest
/// format gate — a non-VTT resource fails closed as
/// [`WebVttError`]; the `Content-Type`/extension gate rides a recorded
/// refinement).
pub fn drive_track_fetch(
    intent: &MediaTrackIntent,
    base: Option<&Url>,
    client: Option<&mut Client>,
    now_ms: u64,
) -> Result<Vec<WebVttCue>, TrackFetchError> {
    let src = intent.src.as_deref().unwrap_or_default();
    let source = MediaSource::parse(src).map_err(TrackFetchError::Source)?;
    let resource =
        load_media_resource(&source, base, client, now_ms).map_err(TrackFetchError::Load)?;
    let vtt = WebVtt::parse(&resource.bytes).map_err(TrackFetchError::Parse)?;
    Ok(vtt.cues().to_vec())
}

#[cfg(test)]
mod tests {
    use super::{OutputAction, PcmRecord, output_action};
    use rowser_media::pipeline::PcmPayload;
    use rowser_script::MediaLoadIntent;

    /// Builds a one-second mono 8 kHz PCM record (8_000 frames — the
    /// lookahead at 0.5 s rides 4_000 frames).
    fn pcm_record() -> PcmRecord {
        PcmRecord {
            payload: PcmPayload {
                sample_rate: 8_000,
                channels: 1,
                samples: vec![0.0; 8_000],
            },
            last_time: 0.0,
            queued_end_frames: 0,
            was_playing: false,
        }
    }

    /// Builds a load intent in the given posture at the given position.
    fn intent(state: &str, current_time: f64) -> MediaLoadIntent {
        MediaLoadIntent {
            which: 0,
            kind: "audio".to_owned(),
            src: Some("tone.wav".to_owned()),
            state: state.to_owned(),
            current_time,
            volume: 1.0,
            muted: false,
            playback_rate: 1.0,
        }
    }

    #[test]
    fn should_prime_the_queue_at_the_playhead_on_the_first_playing_tick() {
        let mut record = pcm_record();
        // The first playing tick: the queue drops (nothing queued yet)
        // and the seat primes at the playhead with the lookahead window.
        let action = output_action(&mut record, &intent("playing", 0.0), 0.0);
        match action {
            OutputAction::Push {
                flush_first,
                start_sample,
                end_sample,
                gain,
            } => {
                assert!(flush_first, "the first tick rides the flush band");
                assert_eq!(start_sample, 0);
                assert_eq!(end_sample, 4_000, "the 0.5 s lookahead rides");
                assert_eq!(gain, 1.0);
            }
            other => panic!("expected a prime push, got {other:?}"),
        }
        assert!(record.was_playing);
        assert_eq!(record.queued_end_frames, 4_000);
    }

    #[test]
    fn should_push_the_advanced_window_on_a_steady_tick() {
        let mut record = pcm_record();
        output_action(&mut record, &intent("playing", 0.0), 0.0);
        // A steady 100 ms tick: the position advances 800 frames (the
        // clock pass's delta × rate); the queue covers to 4_800.
        let action = output_action(&mut record, &intent("playing", 0.1), 0.1);
        match action {
            OutputAction::Push {
                flush_first,
                start_sample,
                end_sample,
                ..
            } => {
                assert!(!flush_first, "the steady band rides no flush");
                assert_eq!(start_sample, 4_000);
                assert_eq!(end_sample, 4_800);
            }
            other => panic!("expected a steady push, got {other:?}"),
        }
        assert_eq!(record.queued_end_frames, 4_800);
    }

    #[test]
    fn should_reprime_on_a_seek_discontinuity() {
        let mut record = pcm_record();
        output_action(&mut record, &intent("playing", 0.0), 0.0);
        // A seek to 0.25 s: the position jumps far past the clock's
        // 0.1 s delta — the discontinuity band re-primes at 2_000.
        let action = output_action(&mut record, &intent("playing", 0.25), 0.1);
        match action {
            OutputAction::Push {
                flush_first,
                start_sample,
                ..
            } => {
                assert!(flush_first, "the seek re-primes with a flush");
                assert_eq!(start_sample, 2_000);
            }
            other => panic!("expected a re-prime push, got {other:?}"),
        }
        assert_eq!(record.queued_end_frames, 6_000);
    }

    #[test]
    fn should_flush_once_on_the_pause_transition_then_stay_idle() {
        let mut record = pcm_record();
        output_action(&mut record, &intent("playing", 0.0), 0.0);
        // The pause transition flushes once (the browser's cut shape).
        let action = output_action(&mut record, &intent("paused", 0.0), 0.1);
        assert!(matches!(action, OutputAction::Flush));
        assert!(!record.was_playing);
        // The idle paused band stays idle (no repeat flush).
        let action = output_action(&mut record, &intent("paused", 0.0), 0.1);
        assert!(matches!(action, OutputAction::Idle));
    }

    #[test]
    fn should_let_the_ended_queue_drain_without_a_flush() {
        let mut record = pcm_record();
        output_action(&mut record, &intent("playing", 0.0), 0.0);
        // The ended band lets the device play the tail out (no flush —
        // the queue never rides past the media end).
        let action = output_action(&mut record, &intent("ended", 1.0), 0.1);
        assert!(matches!(action, OutputAction::Idle));
        assert!(!record.was_playing);
    }

    #[test]
    fn should_gate_the_output_on_the_normal_playback_rate() {
        let mut record = pcm_record();
        let mut intent = intent("playing", 0.0);
        intent.playback_rate = 2.0;
        // The v0 seat plays at the normal rate only — a rate-2 element
        // rides the idle band (the time-stretching output rides later).
        let action = output_action(&mut record, &intent, 0.1);
        assert!(matches!(action, OutputAction::Idle));
        assert!(!record.was_playing);
    }

    #[test]
    fn should_apply_the_muted_and_volume_gain_at_the_push_side() {
        let mut record = pcm_record();
        let mut muted = intent("playing", 0.0);
        muted.muted = true;
        match output_action(&mut record, &muted, 0.0) {
            OutputAction::Push { gain, .. } => assert_eq!(gain, 0.0),
            other => panic!("expected a push, got {other:?}"),
        }

        let mut record = pcm_record();
        let mut half = intent("playing", 0.0);
        half.volume = 0.5;
        match output_action(&mut record, &half, 0.0) {
            OutputAction::Push { gain, .. } => assert_eq!(gain, 0.5),
            other => panic!("expected a push, got {other:?}"),
        }
    }

    #[test]
    fn should_skip_an_empty_payload() {
        let mut record = PcmRecord {
            payload: PcmPayload {
                sample_rate: 8_000,
                channels: 1,
                samples: Vec::new(),
            },
            last_time: 0.0,
            queued_end_frames: 0,
            was_playing: false,
        };
        let action = output_action(&mut record, &intent("playing", 0.0), 0.0);
        assert!(matches!(action, OutputAction::Idle));
    }
}
