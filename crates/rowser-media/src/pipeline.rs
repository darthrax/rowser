//! The media playback pipeline v0 (leg 163 — the Phase 5 decoder/output
//! leg's orchestration layer): the pure glue that opens a loaded media
//! resource (bytes + mediatype — the D169/D170 resource shape) onto the
//! decoder dispatch (v0: the D168 WAV family + the D193 WebM container
//! family) and the D167 element metadata/clock seams.
//!
//! The pipeline owns the load sequence the decoder/output leg drives:
//!
//! - [`MediaPipeline::load`] resets the element (the D167 `set_src`
//!   load shape — `loadstart` rides), normalizes the mediatype token
//!   (trim + lowercase + the parameter strip), dispatches to the v0
//!   dispatch (the WAV family aliases + the WebM family), and notes the
//!   resource's duration through the element's metadata seam
//!   (`loadedmetadata` rides; autoplay starts playback when set).
//! - Every failure shape fails closed (the D56/D57 posture — a failed
//!   open never becomes a partial playback session): the element stays
//!   in the loading posture and the previously opened resource is
//!   replaced even when the new load fails (the browser shape — the
//!   load algorithm reruns on every source set).
//!
//! The pipeline is pure state — the pipeline module itself carries no
//! dependencies (the cpal output seat landed at leg 187 (D195) as the
//! crate's [`crate::output`] module; the FLAC/MP3/Ogg/Opus decoders +
//! the WebM codec decoders ride later legs per the plan §2 crate table's
//! Tier-A reservation — the WebM container demux landed at leg 185
//! (D193) as the pure parse layer). The host loading layer (the
//! document-base resolution + the http(s)/file fetch) rides
//! rowser-shell's `load_media_resource` (D170) — the pipeline consumes
//! its resource shape.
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
use crate::webm::{WebmDemux, WebmError};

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
    /// not open (v0: the WAV family + the WebM container family — the
    /// FLAC/MP3/Ogg/Opus decoders ride later legs). The normalized token
    /// rides.
    UnsupportedMediaType(String),
    /// The WAV family matched but the payload failed to parse — the
    /// D168 decoder's fail-closed taxonomy rides.
    Decode(WavError),
    /// The WebM family matched but the container failed to demux — the
    /// D193 demuxer's fail-closed taxonomy rides.
    Demux(WebmError),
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
            Self::Demux(err) => {
                // WebmError is a Debug-only taxonomy (the D193 shape —
                // the variant names carry the meaning).
                write!(f, "the media payload failed to demux: {err:?}")
            }
        }
    }
}

impl std::error::Error for MediaPipelineError {}

/// The mediatype tokens the v0 decoder dispatch opens as WAV (the common
/// family aliases — the match rides the normalized token: trimmed,
/// lowercased, parameter-stripped).
const WAV_MEDIA_TYPES: [&str; 4] = ["audio/wav", "audio/x-wav", "audio/wave", "audio/vnd.wave"];

/// The mediatype tokens the v0 decoder dispatch opens as WebM (the
/// container family — the D174 file table's `.webm` default rides the
/// `video/webm` token; the audio-only shape rides `audio/webm`).
const WEBM_MEDIA_TYPES: [&str; 2] = ["video/webm", "audio/webm"];

/// The decoded PCM payload view (the D195 output seat's payload): the
/// format facts + the normalized interleaved `f32` frame view (the D168
/// decoder's shape — the host's playback tick pushes it through the
/// [`crate::output`] sink at the element's gain).
#[derive(Debug)]
pub struct PcmPayload {
    /// The sample rate in Hz (the D168 metadata shape).
    pub sample_rate: u32,
    /// The channel count (the D168 metadata shape — interleaved).
    pub channels: u16,
    /// The normalized interleaved `f32` samples (the D168 view — the
    /// output seat's push payload; owned, the D194 owned-copy posture).
    pub samples: Vec<f32>,
}

/// One playback session: the D167 element state spine + the opened
/// resource (the dispatch seam the decoder/output legs extend — the v0
/// set: the WAV decoder + the WebM demux). The pipeline owns the load
/// sequence; the element owns the posture/events/clock.
///
/// See the [module documentation](self) for the load shape + the
/// fail-closed posture.
#[derive(Debug)]
pub struct MediaPipeline {
    element: MediaElement,
    resource: Option<OpenedResource>,
}

/// The resource a successful open left on the pipeline (the v0 set —
/// the WAV decoder (the D168 PCM payload + the duration) + the WebM
/// demux (the D193 container metadata — the duration the element's
/// metadata seam consumes; the decode legs pair the track records)).
// The payload fields ride for the decode legs' pairing — no reader
// rides them yet (the D188 provenance-field precedent — the
// recorded refinement class).
#[allow(dead_code)] // the payload fields — the decode legs' pairing rides later legs
#[derive(Debug)]
enum OpenedResource {
    Wav(WavDecoder),
    Webm(WebmDemux),
}

impl MediaPipeline {
    /// Builds a pipeline for one element kind (the D167 posture —
    /// [`crate::element::PlaybackState::Unloaded`] until the first
    /// load).
    pub fn new(kind: MediaKind) -> Self {
        Self {
            element: MediaElement::new(kind),
            resource: None,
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

    /// The decoded PCM payload view of the opened resource (the D195
    /// output seat's read side): the WAV family exposes its D168 f32
    /// view + the format facts; the WebM family reports `None` at v0
    /// (the codec decoders ride later legs — the D193/D194 recorded
    /// maps). `None` also when no resource is open.
    pub fn opened_pcm(&self) -> Option<PcmPayload> {
        match self.resource.as_ref()? {
            OpenedResource::Wav(decoder) => Some(PcmPayload {
                sample_rate: decoder.sample_rate(),
                channels: decoder.channels(),
                samples: decoder.to_f32_samples(),
            }),
            OpenedResource::Webm(_) => None,
        }
    }

    /// Opens a loaded media resource onto the pipeline: the element's
    /// source is set (the D167 load shape — `loadstart` rides), the
    /// mediatype token is normalized and dispatched to the v0 dispatch
    /// (the WAV family + the WebM container family), and the duration
    /// feeds the element's metadata seam (`loadedmetadata` rides;
    /// autoplay starts playback when set).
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
        self.resource = None;
        self.element.set_src(src);

        let token = normalize_media_type(media_type).ok_or(MediaPipelineError::MissingMediaType)?;
        let duration = if WAV_MEDIA_TYPES.contains(&token.as_str()) {
            let decoder = WavDecoder::parse(bytes).map_err(MediaPipelineError::Decode)?;
            let duration = decoder.duration();
            self.resource = Some(OpenedResource::Wav(decoder));
            Some(duration)
        } else if WEBM_MEDIA_TYPES.contains(&token.as_str()) {
            let demux = WebmDemux::parse(bytes).map_err(MediaPipelineError::Demux)?;
            let duration = demux.duration();
            self.resource = Some(OpenedResource::Webm(demux));
            duration
        } else {
            return Err(MediaPipelineError::UnsupportedMediaType(token));
        };

        self.element.note_metadata(duration);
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

    // --- the WebM dispatch pins (the D193 container layer) ---

    /// The EBML element ID bytes at the minimal width (the D168/D186
    /// hand-built-bytes shape — the D193 module's builder rides).
    fn id_bytes(id: u64) -> Vec<u8> {
        let width = (1u32..=8)
            .find(|&w| id < (1u64 << (7 * (w + 1))))
            .expect("the ID fits the 8-byte width");
        (0..width).rev().map(|s| (id >> (8 * s)) as u8).collect()
    }

    /// The data-size bytes at the minimal known width.
    fn size_bytes(value: usize) -> Vec<u8> {
        let value = value as u64;
        let width = (1u32..=8)
            .find(|&w| value < (1u64 << (7 * w)) - 1)
            .expect("the size fits the 8-byte width");
        let marker = 1u8 << (8 - width);
        let mut out = vec![(value >> (8 * (width - 1))) as u8 | marker];
        out.extend((0..width - 1).rev().map(|s| (value >> (8 * s)) as u8));
        out
    }

    /// One EBML element: the ID + the known data size + the body.
    fn el(id: u64, body: &[u8]) -> Vec<u8> {
        let mut out = id_bytes(id);
        out.extend_from_slice(&size_bytes(body.len()));
        out.extend_from_slice(body);
        out
    }

    fn uint_el(id: u64, value: u64) -> Vec<u8> {
        let bytes = if value == 0 {
            vec![0]
        } else {
            value.to_be_bytes().to_vec()
        };
        let first = bytes.iter().position(|&b| b != 0).expect("non-zero");
        el(id, &bytes[first..])
    }

    fn string_el(id: u64, s: &str) -> Vec<u8> {
        el(id, s.as_bytes())
    }

    fn f64_el(id: u64, v: f64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }

    /// The minimal WebM fixture (the D193 shape): the EBML header (the
    /// `webm` DocType) + the Segment with the 1 MHz scale + the 1000.0
    /// f64 duration (the 1.0-second shape — the measured ffmpeg token
    /// shape rides).
    fn minimal_webm() -> Vec<u8> {
        let mut header = uint_el(0x4286, 1); // EBMLVersion
        header.extend_from_slice(&string_el(0x4282, "webm")); // DocType
        let ebml = el(0x1A45DFA3, &header);
        let mut info = uint_el(0x2AD7B1, 1_000_000); // TimestampScale
        info.extend_from_slice(&f64_el(0x4489, 1000.0)); // Duration
        let info = el(0x1549A966, &info);
        let segment = el(0x18538067, &info);
        [ebml, segment].concat()
    }

    #[test]
    fn should_open_a_webm_resource_and_note_metadata() {
        let mut pipeline = MediaPipeline::new(MediaKind::Video);
        pipeline
            .load("clip.webm", &minimal_webm(), Some("video/webm"))
            .expect("the webm resource opens");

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
    fn should_open_an_audio_webm_resource() {
        // The audio/webm token family rides the same demux arm (the
        // audio-only WebM shape — the D8/D9 floor's container family).
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline
            .load("tone.webm", &minimal_webm(), Some("audio/webm"))
            .expect("the audio webm resource opens");
        assert_eq!(pipeline.element().duration(), Some(1.0));
    }

    #[test]
    fn should_fail_closed_on_a_malformed_webm_payload() {
        let mut pipeline = MediaPipeline::new(MediaKind::Video);
        let err = pipeline
            .load("broken.webm", b"not a webm at all", Some("video/webm"))
            .expect_err("a malformed payload fails closed");
        assert!(matches!(err, MediaPipelineError::Demux(_)));
        assert_eq!(pipeline.element().state(), PlaybackState::Loading);
        assert_eq!(pipeline.element().duration(), None);
    }

    #[test]
    fn should_start_playback_when_autoplay_rides_the_webm_load() {
        let mut pipeline = MediaPipeline::new(MediaKind::Video);
        pipeline.element_mut().set_autoplay(true);
        pipeline
            .load("clip.webm", &minimal_webm(), Some("video/webm"))
            .expect("the webm resource opens");
        assert_eq!(pipeline.element().state(), PlaybackState::Playing);
    }

    #[test]
    fn should_expose_the_wav_pcm_payload_on_the_pipeline() {
        // A 16-bit mono 8 kHz one-second fixture: the payload view
        // carries the format facts + the normalized f32 frame view (the
        // D168 decoder's shape — the output seat's payload).
        let data: Vec<u8> = vec![0u8; 16_000]; // 8_000 frames × 2 bytes
        let mut pipeline = MediaPipeline::new(MediaKind::Audio);
        pipeline
            .load(
                "tone.wav",
                &wav_file(1, 8_000, 16, &data),
                Some("audio/wav"),
            )
            .expect("the wav resource opens");
        let payload = pipeline
            .opened_pcm()
            .expect("the wav family exposes its payload");
        assert_eq!(payload.sample_rate, 8_000);
        assert_eq!(payload.channels, 1);
        assert_eq!(payload.samples.len(), 8_000);
    }

    #[test]
    fn should_report_no_pcm_payload_for_the_webm_family() {
        // The WebM family carries no decoded payload at v0 (the codec
        // decoders ride later legs — the D193/D194 recorded maps); the
        // honest shape is `None`.
        let mut pipeline = MediaPipeline::new(MediaKind::Video);
        pipeline
            .load("clip.webm", &minimal_webm(), Some("video/webm"))
            .expect("the webm resource opens");
        assert!(pipeline.opened_pcm().is_none());
    }
}
