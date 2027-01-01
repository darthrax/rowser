//! The media playback pipeline v0 (leg 163 — the Phase 5 decoder/output
//! leg's orchestration layer): the pure glue that opens a loaded media
//! resource (bytes + mediatype — the D169/D170 resource shape) onto the
//! decoder dispatch (v0: the D168 WAV family) and the D167 element
//! metadata/clock seams.
//!
//! The pipeline owns the load sequence the decoder/output leg drives:
//!
//! - [`MediaPipeline::load`] resets the element (the D167 `set_src`
//!   load shape — `loadstart` rides), normalizes the mediatype token
//!   (trim + lowercase + the parameter strip), dispatches to the v0
//!   decoder (the WAV family aliases), and notes the decoder's duration
//!   through the element's metadata seam (`loadedmetadata` rides;
//!   autoplay starts playback when set).
//! - Every failure shape fails closed (the D56/D57 posture — a failed
//!   open never becomes a partial playback session): the element stays
//!   in the loading posture and the previously opened resource is
//!   replaced even when the new load fails (the browser shape — the
//!   load algorithm reruns on every source set).
//!
//! The pipeline is pure state — zero dependencies (the crate stays
//! dependency-free; the cpal output + the FLAC/MP3/Ogg/Opus/WebM
//! decoders ride later legs per the plan §2 crate table's Tier-A
//! reservation). The host loading layer (the document-base resolution +
//! the http(s)/file fetch) rides rowser-shell's `load_media_resource`
//! (D170) — the pipeline consumes its resource shape.
//!
//! # Examples
//!
//! ```
//! use rowser_media::element::{MediaKind, PlaybackState};
//! use rowser_media::pipeline::MediaPipeline;
//!
//! /// Builds one RIFF chunk: the tag + the little-endian size + the
//! /// body (+ one padding byte when the body is odd).
//! fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
//!     let mut out = tag.to_vec();
//!     out.extend_from_slice(&(body.len() as u32).to_le_bytes());
//!     out.extend_from_slice(body);
//!     if body.len() % 2 == 1 {
//!         out.push(0);
//!     }
//!     out
//! }
//!
//! // A minimal 16-bit mono 8 kHz WAV carrying exactly one second.
//! let mut fmt = Vec::new();
//! fmt.extend_from_slice(&1u16.to_le_bytes()); // PCM format tag
//! fmt.extend_from_slice(&1u16.to_le_bytes()); // mono
//! fmt.extend_from_slice(&8_000u32.to_le_bytes()); // sample rate
//! fmt.extend_from_slice(&16_000u32.to_le_bytes()); // byte rate
//! fmt.extend_from_slice(&2u16.to_le_bytes()); // block align
//! fmt.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
//! let mut body = b"WAVE".to_vec();
//! body.extend_from_slice(&chunk(b"fmt ", &fmt));
//! body.extend_from_slice(&chunk(b"data", &vec![0u8; 16_000]));
//! let mut wav = b"RIFF".to_vec();
//! wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
//! wav.extend_from_slice(&body);
//!
//! let mut pipeline = MediaPipeline::new(MediaKind::Audio);
//! pipeline
//!     .load("tone.wav", &wav, Some("audio/wav"))
//!     .expect("the wav resource opens");
//! assert_eq!(pipeline.element().duration(), Some(1.0));
//! assert_eq!(pipeline.element().state(), PlaybackState::Paused);
//! ```
use std::fmt;

use crate::element::MediaElement;
use crate::element::MediaKind;
use crate::wav::{WavDecoder, WavError};

/// Why a media resource could not be opened on the pipeline (the
/// fail-closed D56/D57 posture — a failed open never becomes a partial
/// playback session; the element stays in the loading posture).
#[derive(Debug)]
pub enum MediaPipelineError {
    /// The resource carried no mediatype — the `data:` URL omitted it,
    /// the http(s) response carried no `Content-Type` (the D174 seam
    /// rides verbatim; no sniffing), or the `file:` path carried no
    /// defaultable extension (the D174 table).
    MissingMediaType,
    /// The mediatype names a media family the v0 decoder dispatch does
    /// not open (v0: the WAV family only — the FLAC/MP3/Ogg/Opus
    /// decoders + the WebM demux ride later legs). The normalized token
    /// rides.
    UnsupportedMediaType(String),
    /// The WAV family matched but the payload failed to parse — the
    /// D168 decoder's fail-closed taxonomy rides.
    Decode(WavError),
}

impl fmt::Display for MediaPipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMediaType => f.write_str("the media resource carries no mediatype"),
            Self::UnsupportedMediaType(token) => {
                write!(
                    f,
                    "the media type {token:?} is not supported by the v0 decoder dispatch"
                )
            }
            Self::Decode(err) => {
                // WavError is a Debug-only taxonomy (the D168 shape —
                // the variant names carry the meaning).
                write!(f, "the media payload failed to decode: {err:?}")
            }
        }
    }
}

impl std::error::Error for MediaPipelineError {}

/// The mediatype tokens the v0 decoder dispatch opens as WAV (the common
/// family aliases — the match rides the normalized token: trimmed,
/// lowercased, parameter-stripped).
const WAV_MEDIA_TYPES: [&str; 4] = ["audio/wav", "audio/x-wav", "audio/wave", "audio/vnd.wave"];

/// One playback session: the D167 element state spine + the opened
/// decoder resource (v0: the WAV decoder — the dispatch seam later
/// decoder legs extend). The pipeline owns the load sequence; the
/// element owns the posture/events/clock.
///
/// See the [module documentation](self) for the load shape + the
/// fail-closed posture.
#[derive(Debug)]
pub struct MediaPipeline {
    element: MediaElement,
    decoder: Option<WavDecoder>,
}

impl MediaPipeline {
    /// Builds a pipeline for one element kind (the D167 posture —
    /// [`crate::element::PlaybackState::Unloaded`] until the first
    /// load).
    pub fn new(kind: MediaKind) -> Self {
        Self {
            element: MediaElement::new(kind),
            decoder: None,
        }
    }

    /// The element state spine the pipeline drives (the posture/events/
    /// clock surface — the realm/controls/output legs ride it).
    pub fn element(&self) -> &MediaElement {
        &self.element
    }

    /// The mutable element surface (the load-time setters — the
    /// volume/mute/loop/rate/autoplay posture the browser legs ride).
    pub fn element_mut(&mut self) -> &mut MediaElement {
        &mut self.element
    }

    /// Opens a loaded media resource onto the pipeline: the element's
    /// source is set (the D167 load shape — `loadstart` rides), the
    /// mediatype token is normalized and dispatched to the v0 decoder
    /// (the WAV family), and the decoder's duration feeds the element's
    /// metadata seam (`loadedmetadata` rides; autoplay starts playback
    /// when set).
    ///
    /// `bytes` is the resource payload (the D169/D170 resource shape —
    /// the inline `data:` decode, the http(s) fetch body, or the `file:`
    /// read); `media_type` is the mediatype exactly as carried (the
    /// `data:` URL's or — once the `Content-Type` seam lands — the
    /// response header's; parameters ride and are stripped at
    /// dispatch). Every failure shape fails closed
    /// ([`MediaPipelineError`]) and replaces any previously opened
    /// resource (the browser shape — the load algorithm reruns on every
    /// source set).
    pub fn load(
        &mut self,
        src: impl Into<String>,
        bytes: &[u8],
        media_type: Option<&str>,
    ) -> Result<(), MediaPipelineError> {
        // A new load replaces any previously opened resource (the
        // browser shape — the load algorithm reruns on every source set).
        self.decoder = None;
        self.element.set_src(src);

        let token = normalize_media_type(media_type).ok_or(MediaPipelineError::MissingMediaType)?;
        let decoder = if WAV_MEDIA_TYPES.contains(&token.as_str()) {
            WavDecoder::parse(bytes).map_err(MediaPipelineError::Decode)?
        } else {
            return Err(MediaPipelineError::UnsupportedMediaType(token));
        };

        let duration = decoder.duration();
        self.decoder = Some(decoder);
        self.element.note_metadata(Some(duration));
        Ok(())
    }
}

/// Normalizes a mediatype into its dispatch token: the ASCII whitespace
/// trim + the parameter strip (`;`-head) + the lowercase fold. `None`
/// when the mediatype is absent or carries no non-blank token (the
/// fail-closed posture — the caller fails closed as missing).
fn normalize_media_type(media_type: Option<&str>) -> Option<String> {
    let raw = media_type?.trim_matches(|c: char| c.is_ascii_whitespace());
    if raw.is_empty() {
        return None;
    }
    let token = raw
        .split_once(';')
        .map_or(raw, |(head, _)| head)
        .trim_matches(|c: char| c.is_ascii_whitespace());
    if token.is_empty() {
        return None;
    }
    Some(token.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{MediaPipeline, MediaPipelineError};
    use crate::element::{MediaEvent, MediaKind, PlaybackState};

    /// Builds one RIFF chunk: the 4-byte tag + the little-endian size +
    /// the body (+ one padding byte when the body is odd — the RIFF
    /// word-alignment rule).
    fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// Builds a 16-byte PCM `fmt ` chunk body.
    fn fmt_body(audio_format: u16, channels: u16, sample_rate: u32, bits: u16) -> Vec<u8> {
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits) / 8;
        let block_align =
            u16::try_from(u32::from(channels) * u32::from(bits) / 8).expect("block align fits");
        let mut body = Vec::new();
        body.extend_from_slice(&audio_format.to_le_bytes());
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes());
        body.extend_from_slice(&byte_rate.to_le_bytes());
        body.extend_from_slice(&block_align.to_le_bytes());
        body.extend_from_slice(&bits.to_le_bytes());
        body
    }

    /// Builds a full RIFF/WAVE file: the header + the `fmt ` chunk + the
    /// data chunk.
    fn wav_file(channels: u16, sample_rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let fmt = chunk(b"fmt ", &fmt_body(1, channels, sample_rate, bits));
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(&fmt);
        body.extend_from_slice(&chunk(b"data", data));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A minimal valid 16-bit mono 8 kHz WAV carrying exactly one second
    /// of data (8,000 frames = 16,000 bytes).
    fn one_second_wav() -> Vec<u8> {
        wav_file(1, 8_000, 16, &vec![0u8; 16_000])
    }

    #[test]
    fn should_open_a_wav_resource_and_note_metadata() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline
            .load("tone.wav", &one_second_wav(), Some("audio/wav"))
            .expect("the wav resource opens");

        let element = pipeline.element();
        assert_eq!(element.state(), PlaybackState::Paused);
        assert_eq!(element.duration(), Some(1.0));
        assert_eq!(
            pipeline.element_mut().drain_events(),
            vec![
                MediaEvent::LoadStart,
                MediaEvent::LoadedMetadata {
                    duration: Some(1.0)
                },
            ]
        );
    }

    #[test]
    fn should_normalize_the_mediatype_token_before_dispatch() {
        // The dispatch gate owns the token shape: case, surrounding
        // whitespace, and parameters never change the family match.
        for media_type in [
            "audio/wav",
            "Audio/WAV",
            "audio/wav; codec=PCM",
            " audio/x-wav ",
            "audio/wave",
            "audio/vnd.wave",
        ] {
            let mut pipeline = MediaPipeline::new(MediaKind::Audio);
            pipeline
                .load("tone.wav", &one_second_wav(), Some(media_type))
                .unwrap_or_else(|err| panic!("{media_type:?} must open: {err}"));
            assert_eq!(pipeline.element().duration(), Some(1.0));
        }
    }

    #[test]
    fn should_fail_closed_when_the_mediatype_is_missing() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        let err = pipeline
            .load("tone.wav", &one_second_wav(), None)
            .expect_err("a missing mediatype fails closed");
        assert!(matches!(err, MediaPipelineError::MissingMediaType));

        // The element stays in the loading posture — the metadata pass
        // never runs on a failed open (the D56/D57 fail-closed shape).
        let element = pipeline.element();
        assert_eq!(element.state(), PlaybackState::Loading);
        assert_eq!(element.duration(), None);
        assert_eq!(
            pipeline.element_mut().drain_events(),
            vec![MediaEvent::LoadStart]
        );
    }

    #[test]
    fn should_fail_closed_on_an_unsupported_mediatype() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        let err = pipeline
            .load("tone.mp3", &one_second_wav(), Some("audio/mpeg"))
            .expect_err("an unsupported family fails closed");
        match err {
            MediaPipelineError::UnsupportedMediaType(token) => {
                assert_eq!(token, "audio/mpeg");
            }
            other => panic!("expected UnsupportedMediaType, got {other:?}"),
        }
        assert_eq!(pipeline.element().state(), PlaybackState::Loading);
        assert_eq!(pipeline.element().duration(), None);
    }

    #[test]
    fn should_fail_closed_on_a_malformed_wav_payload() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        let err = pipeline
            .load("broken.wav", b"not a riff at all", Some("audio/wav"))
            .expect_err("a malformed payload fails closed");
        assert!(matches!(err, MediaPipelineError::Decode(_)));
        assert_eq!(pipeline.element().state(), PlaybackState::Loading);
        assert_eq!(pipeline.element().duration(), None);
    }

    #[test]
    fn should_replace_the_previous_resource_on_a_new_load() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline
            .load("tone.wav", &one_second_wav(), Some("audio/wav"))
            .expect("the first load opens");
        assert_eq!(pipeline.element_mut().drain_events().len(), 2);

        // The second load replaces the resource even when it fails (the
        // browser shape — the load algorithm reruns on every source set).
        let err = pipeline
            .load("other.wav", &one_second_wav(), None)
            .expect_err("the replacement fails closed");
        assert!(matches!(err, MediaPipelineError::MissingMediaType));

        let element = pipeline.element();
        assert_eq!(element.state(), PlaybackState::Loading);
        assert_eq!(element.duration(), None);
        assert_eq!(
            pipeline.element_mut().drain_events(),
            vec![MediaEvent::LoadStart]
        );
    }

    #[test]
    fn should_start_playback_when_autoplay_is_set() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline.element_mut().set_autoplay(true);
        pipeline
            .load("tone.wav", &one_second_wav(), Some("audio/wav"))
            .expect("the wav resource opens");

        assert_eq!(pipeline.element().state(), PlaybackState::Playing);
        assert_eq!(
            pipeline.element_mut().drain_events(),
            vec![
                MediaEvent::LoadStart,
                MediaEvent::LoadedMetadata {
                    duration: Some(1.0)
                },
                MediaEvent::Play,
            ]
        );
    }

    #[test]
    fn should_drive_the_end_seam_through_the_opened_duration() {
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline
            .load("tone.wav", &one_second_wav(), Some("audio/wav"))
            .expect("the wav resource opens");
        pipeline.element_mut().drain_events();

        pipeline.element_mut().play();
        pipeline.element_mut().advance_time(1.0);

        let element = pipeline.element();
        assert_eq!(element.state(), PlaybackState::Ended);
        assert_eq!(element.current_time(), 1.0);
        assert_eq!(
            pipeline.element_mut().drain_events(),
            vec![
                MediaEvent::Play,
                MediaEvent::TimeUpdate { time: 1.0 },
                MediaEvent::Ended,
            ]
        );
    }

    #[test]
    fn should_keep_the_element_surface_reachable() {
        let mut pipeline = MediaPipeline::new(MediaKind::Video);
        assert_eq!(pipeline.element().kind(), MediaKind::Video);
        assert_eq!(pipeline.element().state(), PlaybackState::Unloaded);

        pipeline.element_mut().set_loop(true);
        assert!(pipeline.element().is_looping());
    }
}
