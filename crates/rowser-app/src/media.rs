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
use rowser_media::pipeline::{MediaPipeline, MediaPipelineError};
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
}

/// Drives one pending load intent through the Phase 5 layers: the D169
/// classification + the D170 resource load (the client-less shape rides
/// the `data:`/`file:` bands) + the D171 pipeline dispatch. The `Ok`
/// result is the decoder duration for the metadata feed (`None` — the
/// unknown-duration streaming shape); every failure rides
/// [`MediaDriveError`] (the element stays in the loading posture — the
/// recorded no-error-posture shape).
pub fn drive_load(
    intent: &MediaLoadIntent,
    base: Option<&Url>,
    client: Option<&mut Client>,
    now_ms: u64,
) -> Result<Option<f64>, MediaDriveError> {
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
    Ok(pipeline.element().duration())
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
