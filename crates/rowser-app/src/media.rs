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
//! unknown extensions fail closed `None`). The v0 dispatch still opens
//! the WAV family only, so the `bench/video.html` `test.webm` shape
//! reaches the dispatch as `video/webm` and fails closed
//! `UnsupportedMediaType` until the WebM demux leg rides.

use std::fmt;

use rowser_media::element::MediaKind;
use rowser_media::pipeline::{MediaPipeline, MediaPipelineError};
use rowser_media::source::{MediaSource, MediaSourceError};
use rowser_net::{Client, Url};
use rowser_script::MediaLoadIntent;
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

/// The per-realm media host state (the D100 window-level-state precedent:
/// the record + the clock base die with the realm swap — the reset rides
/// the three realm-restart sites; the per-tab survival rides a recorded
/// refinement).
#[derive(Debug, Default)]
pub struct MediaHostState {
    /// The drive records keyed by the tree-order index (sparse — the
    /// `None` slots fill on demand).
    records: Vec<Option<DriveRecord>>,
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
