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
//! - [`source`] — the media resource source seam v0 (D169): the pure
//!   resource-classification layer of the decoder/output leg — the
//!   `src` reference split into empty / inline `data:` / absolute /
//!   relative shapes, with the fail-closed RFC 2397 data-url decode
//!   (mediatype + percent/base64 payload) the decoder legs consume.
//! - [`pipeline`] — the media playback pipeline v0 (D171): the pure
//!   orchestration layer of the decoder/output leg — the resource shape
//!   (bytes + mediatype) opened onto the decoder dispatch (v0: the WAV
//!   family + the WebM container family) and the element metadata/clock
//!   seams; the [`pipeline::PcmPayload`] view (D195) exposes the WAV
//!   family's decoded f32 payload to the output seat.
//! - [`output`] — the audio output seat v0 (D195): the Phase 5
//!   decoder/output leg's output half (the D8 locked audio stack — cpal;
//!   the crate's first dependency, the plan §2 crate table's Tier-A
//!   reservation) — the [`output::AudioSink`] surface + the
//!   [`output::CpalSink`] device seat (the bounded sample queue + the
//!   per-format monomorphized stream builder) + the fail-closed open
//!   taxonomy; the FLAC/MP3/Ogg/Opus decoders + the WebM codec decoders
//!   ride later legs.
//! - [`webm`] — the WebM (EBML/Matroska) container demux v0 (D193): the
//!   pure parse layer of the WebM demux — the EBML header walk (the
//!   DocType gate) + the Segment's Info (the timestamp scale + the
//!   duration in seconds) + the Tracks block (the track records — the
//!   type/codec/audio-rate/channels/pixel-dimension surface); the
//!   stop-at-Cluster v0 walk shape; the cluster payload walk + the
//!   codec decoders ride later legs.
//! - [`webvtt`] — the WebVTT caption parser v0 (D186): the first pure
//!   layer of the captions floor (features.md M2) — the fail-closed
//!   parse gate (the UTF-8 + the BOM strip + the CRLF normalization +
//!   the optional `WEBVTT` header + the block walk) + the cue records
//!   (timing + raw text + the optional identifier); the NOTE/STYLE/
//!   REGION vocabulary skips.
//!
//! What stands (the D167–D172 + D195 recorded refinement maps): the rest
//! of the decoder/output leg (the D8 FLAC/MP3/Ogg/Opus decoders + the
//! WebM VP8/VP9 + Vorbis/Opus codec decoders — the cpal output seat
//! landed at D195 riding the WAV payload; the WebM container demux
//! landed at D193/D194 — the codec decoders ride later legs per D9), the
//! layout/paint (the element rendering + the basic-controls UI —
//! features.md M1), and the captions' consumer legs (features.md M2's
//! `<track>` element surface + the host fetch + the cue display — the
//! parser layer landed at D186; the inline markup + the cue settings +
//! the region wiring ride the recorded refinements). The realm surface
//! (`HTMLMediaElement` JS bindings) landed at D172 (rowser-script's
//! `media.rs` — the D167 spine's binding-layer mirror); the host
//! resource loader landed at D170 and the orchestration seam at D171.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and docs/decisions.md
//! (tiers; the D8/D9 media-floor choices).

pub mod element;
pub mod output;
pub mod pipeline;
pub mod source;
pub mod wav;
pub mod webm;
pub mod webvtt;
