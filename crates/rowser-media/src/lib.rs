//! Audio/video elements, decoders, and captions.
//!
//! Phase 5 (media) lands here per plan §2's crate table ("our elements" +
//! the Tier-A decoder reservation — cpal/symphonia/decoders ride the
//! decoder/output leg). The landed slices:
//!
//! - [`element`] — the media element state model v0 (D167): the playback
//!   posture + the time/volume/mute/loop/rate/autoplay surface + the v0
//!   event vocabulary behind the drain seam + the consumer-driven clock
//!   (`note_metadata`/`advance_time`) the decoder/output leg drives.
//! - [`wav`] — the WAV (RIFF/PCM) decoder v0 (D168): the first pure
//!   decoder layer of the D8 list — the fail-closed format gate + the
//!   PCM payload + the normalized `f32` sample view + the duration the
//!   element's metadata seam takes.
//!
//! What stands (the D167/D168 recorded refinement maps): the rest of the
//! decoder/output leg (the D8/D9 cpal output + the FLAC/MP3/Ogg/Opus
//! decoders; video best-effort WebM per D9), the realm surface
//! (`HTMLMediaElement` JS bindings), the layout/paint (the element
//! rendering + the basic-controls UI — features.md M1), and the captions
//! (features.md M2's `<track>`/WebVTT).
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (tiers; the D8/D9 media-floor choices).

pub mod element;
pub mod wav;
