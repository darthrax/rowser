//! The WAV (RIFF/PCM) decoder v0 — the first pure decoder layer of the D8
//! audio decoder list (plan §1 media floor; Phase 5's decoder/output leg,
//! pure layer first per the D96–D100 layering precedent).
//!
//! The parser is synchronous, allocation-honest, and offline: it takes the
//! resource bytes and produces the format facts + the raw PCM payload + the
//! normalized `f32` sample view. It is the metadata source the consumer-
//! driven clock rides (the D167 seam — [`crate::element::MediaElement::note_metadata`]
//! takes the duration; [`crate::element::MediaElement::advance_time`] is the
//! tick the output leg drives). Resource loading (fetch/file) and the
//! audio output (cpal) ride the later decoder/output leg; the FLAC/MP3/
//! Ogg/Opus decoders + the WebM demux ride their own Phase 5 legs (D8/D9).
//!
//! # Examples
//!
//! ```
//! use rowser_media::wav::WavDecoder;
//!
//! // A minimal valid WAV: RIFF/WAVE + a 16-byte PCM fmt chunk
//! // (PCM, 1 channel, 8 kHz, 16-bit) + a 2-byte data chunk.
//! let bytes: Vec<u8> = vec![
//!     b'R', b'I', b'F', b'F', 38, 0, 0, 0, b'W', b'A', b'V', b'E',
//!     b'f', b'm', b't', b' ', 16, 0, 0, 0,
//!     1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 16, 0,
//!     b'd', b'a', b't', b'a', 2, 0, 0, 0, 0, 0x80,
//! ];
//! let wav = WavDecoder::parse(&bytes).expect("valid wav");
//! assert_eq!(wav.sample_rate(), 8_000);
//! assert_eq!(wav.channels(), 1);
//! assert_eq!(wav.bits_per_sample(), 16);
//! assert_eq!(wav.frame_count(), 1);
//! assert_eq!(wav.to_f32_samples(), vec![-1.0]);
//! ```

/// Fail-closed parse errors for the WAV decoder (the D56/D57 fail-closed
/// discipline — a malformed resource never parses into a partial decoder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavError {
    /// The input is shorter than the 12-byte RIFF header.
    TooShort,
    /// The leading magic is not `RIFF`.
    BadRiff,
    /// The form type is not `WAVE`.
    BadWave,
    /// No `fmt ` chunk appeared before the end of the chunk walk.
    MissingFmt,
    /// The `fmt ` chunk's size field is below the 16-byte PCM header.
    TruncatedFmt,
    /// The format tag is not PCM (`1`) — v0 decodes integer PCM only
    /// (float/Extensible/ADPCM et al. ride the recorded refinements).
    UnsupportedFormat,
    /// A format field is invalid (zero channels, sample rate, or bit depth).
    InvalidFormat,
    /// The bit depth is outside the v0 set `{8, 16, 24, 32}`.
    UnsupportedBitDepth,
    /// No `data` chunk appeared before the end of the chunk walk.
    MissingData,
}

/// The parsed WAV format facts — the `fmt ` chunk's PCM subset (the v0
/// surface; the extensible-channel-mask fields ride the refinements).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavMetadata {
    /// Samples per second.
    pub sample_rate: u32,
    /// Channel count (the payload is interleaved).
    pub channels: u16,
    /// Bits per sample — one of `{8, 16, 24, 32}`.
    pub bits_per_sample: u16,
}

/// A parsed WAV resource: the format facts + the raw PCM payload.
///
/// Constructed only via [`WavDecoder::parse`] (the fail-closed gate — the
/// invariants the accessors and the sample view rely on hold by
/// construction).
#[derive(Clone, Debug)]
pub struct WavDecoder {
    metadata: WavMetadata,
    pcm: Vec<u8>,
}

impl WavDecoder {
    /// Parses a WAV resource from its bytes — the fail-closed gate: the
    /// RIFF/WAVE magic, the `fmt ` chunk (PCM tag, non-zero format fields,
    /// a supported bit depth), and the `data` chunk (clamped to the bytes
    /// present — a truncated payload floors the frame count; the lenient
    /// shape browsers ride). The RIFF size field is advisory (streaming
    /// files under-report it) and never gates.
    pub fn parse(bytes: &[u8]) -> Result<Self, WavError> {
        if bytes.len() < 12 {
            return Err(WavError::TooShort);
        }
        if &bytes[0..4] != b"RIFF" {
            return Err(WavError::BadRiff);
        }
        if &bytes[8..12] != b"WAVE" {
            return Err(WavError::BadWave);
        }

        let mut metadata: Option<WavMetadata> = None;
        let mut pcm: Option<Vec<u8>> = None;
        let mut offset = 12usize;
        while offset + 8 <= bytes.len() {
            let tag = [
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ];
            let size = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]) as usize;
            let body = offset + 8;
            let body_end = body.saturating_add(size).min(bytes.len());
            if tag == *b"fmt " {
                if size < 16 || body.saturating_add(16) > bytes.len() {
                    return Err(WavError::TruncatedFmt);
                }
                metadata = Some(parse_fmt(&bytes[body..body + 16])?);
            } else if tag == *b"data" {
                pcm = Some(bytes[body..body_end].to_vec());
                break;
            }
            // RIFF chunks are word-aligned: an odd size carries one pad
            // byte. A chunk past the input ends the walk (the truncated
            // shape — the data clamp above is the lenient seat).
            let next = body.saturating_add(size).saturating_add(size % 2);
            if next > bytes.len() {
                break;
            }
            offset = next;
        }

        let Some(metadata) = metadata else {
            return Err(WavError::MissingFmt);
        };
        let Some(pcm) = pcm else {
            return Err(WavError::MissingData);
        };
        Ok(Self { metadata, pcm })
    }

    /// The parsed format facts.
    pub fn metadata(&self) -> WavMetadata {
        self.metadata
    }

    /// Samples per second.
    pub fn sample_rate(&self) -> u32 {
        self.metadata.sample_rate
    }

    /// Channel count (the payload is interleaved).
    pub fn channels(&self) -> u16 {
        self.metadata.channels
    }

    /// Bits per sample — one of `{8, 16, 24, 32}`.
    pub fn bits_per_sample(&self) -> u16 {
        self.metadata.bits_per_sample
    }

    /// Bytes per frame (channels × bytes-per-sample — never zero: the
    /// parse gate confines channels ≥ 1 and the bit depth to the v0 set).
    pub fn frame_size(&self) -> usize {
        usize::from(self.metadata.channels) * (usize::from(self.metadata.bits_per_sample) / 8)
    }

    /// Whole frames in the payload (a partial trailing frame floors —
    /// the truncated-payload shape).
    pub fn frame_count(&self) -> usize {
        self.pcm.len() / self.frame_size()
    }

    /// The duration in seconds (frames ÷ sample rate — zero for an empty
    /// payload; the element's `note_metadata` seam takes it as-is).
    pub fn duration(&self) -> f64 {
        self.frame_count() as f64 / self.metadata.sample_rate as f64
    }

    /// The raw PCM payload bytes (interleaved, little-endian samples).
    pub fn pcm(&self) -> &[u8] {
        &self.pcm
    }

    /// The payload as normalized `f32` samples in `[-1.0, 1.0)` — 8-bit
    /// unsigned centered at 128; 16/24/32-bit signed, divided by their
    /// full-scale magnitude. A partial trailing sample floors (the
    /// truncated-payload shape). The output leg (cpal) consumes this view;
    /// the v0 surface is pure.
    pub fn to_f32_samples(&self) -> Vec<f32> {
        let bytes_per_sample = usize::from(self.metadata.bits_per_sample) / 8;
        self.pcm
            .chunks_exact(bytes_per_sample)
            .map(|sample| match self.metadata.bits_per_sample {
                8 => (sample[0] as f32 - 128.0) / 128.0,
                16 => i16::from_le_bytes([sample[0], sample[1]]) as f32 / 32768.0,
                24 => {
                    let raw = i32::from_le_bytes([
                        sample[0],
                        sample[1],
                        sample[2],
                        if sample[2] & 0x80 != 0 { 0xFF } else { 0x00 },
                    ]);
                    raw as f32 / 8388608.0
                }
                // The parse gate confines the depth to {8, 16, 24, 32}.
                _ => {
                    i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                        / 2147483648.0
                }
            })
            .collect()
    }
}

/// Parses the 16-byte PCM `fmt ` header (the fail-closed gate — the
/// format tag, the zero fields, and the bit-depth set).
fn parse_fmt(fmt: &[u8]) -> Result<WavMetadata, WavError> {
    let audio_format = u16::from_le_bytes([fmt[0], fmt[1]]);
    let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
    let sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
    if audio_format != 1 {
        return Err(WavError::UnsupportedFormat);
    }
    if channels == 0 || sample_rate == 0 || bits == 0 {
        return Err(WavError::InvalidFormat);
    }
    if !matches!(bits, 8 | 16 | 24 | 32) {
        return Err(WavError::UnsupportedBitDepth);
    }
    Ok(WavMetadata {
        sample_rate,
        channels,
        bits_per_sample: bits,
    })
}
#[cfg(test)]
mod tests {
    use crate::element::{MediaElement, MediaKind, PlaybackState};

    use super::{WavDecoder, WavError, WavMetadata};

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

    /// Builds a PCM `fmt ` chunk.
    fn fmt_chunk(audio_format: u16, channels: u16, sample_rate: u32, bits: u16) -> Vec<u8> {
        chunk(
            b"fmt ",
            &fmt_body(audio_format, channels, sample_rate, bits),
        )
    }

    /// Builds a full RIFF/WAVE file: the header + the extra chunks + the
    /// data chunk.
    fn wav_file(extra_chunks: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        for part in extra_chunks {
            body.extend_from_slice(part);
        }
        body.extend_from_slice(&chunk(b"data", data));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A minimal valid 16-bit stereo 44.1 kHz WAV (2 frames of data).
    fn minimal_wav() -> Vec<u8> {
        wav_file(
            &[fmt_chunk(1, 2, 44_100, 16)],
            &[0x00, 0x80, 0xFF, 0x7F, 0x01, 0x00, 0xFE, 0xFF],
        )
    }

    #[test]
    fn should_parse_a_minimal_pcm_wav_when_valid() {
        let wav = WavDecoder::parse(&minimal_wav()).expect("valid wav");
        assert_eq!(
            wav.metadata(),
            WavMetadata {
                sample_rate: 44_100,
                channels: 2,
                bits_per_sample: 16,
            }
        );
        assert_eq!(wav.sample_rate(), 44_100);
        assert_eq!(wav.channels(), 2);
        assert_eq!(wav.bits_per_sample(), 16);
        assert_eq!(wav.frame_size(), 4);
        assert_eq!(wav.frame_count(), 2);
        assert_eq!(wav.pcm().len(), 8);
    }

    #[test]
    fn should_compute_duration_from_frames_and_sample_rate() {
        // 8 kHz mono 16-bit: 16,000 bytes = 8,000 frames = 1.0 s.
        let data = vec![0u8; 16_000];
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 16)], &data)).expect("valid wav");
        assert_eq!(wav.frame_count(), 8_000);
        assert_eq!(wav.duration(), 1.0);
    }

    #[test]
    fn should_skip_unknown_chunks_when_parsing() {
        let list = chunk(b"LIST", b"INFOICOP\xa3\x00\x00\x00ISFT\x00\x00\x00\x00");
        let wav = WavDecoder::parse(&wav_file(
            &[list, fmt_chunk(1, 2, 8_000, 16)],
            &[0x00, 0x80, 0xFF, 0x7F],
        ))
        .expect("valid wav");
        assert_eq!(wav.channels(), 2);
        assert_eq!(wav.frame_count(), 1);
    }

    #[test]
    fn should_clamp_data_when_chunk_size_exceeds_remaining_bytes() {
        // The data chunk's size field claims 100 bytes but only 8 follow.
        let fmt = fmt_chunk(1, 2, 44_100, 16);
        let mut out = b"RIFF".to_vec();
        let body_len = 4 + fmt.len() + 8 + 8;
        out.extend_from_slice(&(body_len as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&fmt);
        out.extend_from_slice(b"data");
        out.extend_from_slice(&100u32.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x80, 0xFF, 0x7F, 0x01, 0x00, 0xFE, 0xFF]);
        let wav = WavDecoder::parse(&out).expect("valid wav");
        assert_eq!(wav.pcm().len(), 8);
        assert_eq!(wav.frame_count(), 2);
    }

    #[test]
    fn should_reject_when_too_short() {
        assert_eq!(WavDecoder::parse(&[]).unwrap_err(), WavError::TooShort);
        assert_eq!(WavDecoder::parse(b"RIFF").unwrap_err(), WavError::TooShort);
        assert_eq!(
            WavDecoder::parse(b"RIFF\x04\x00\x00\x00").unwrap_err(),
            WavError::TooShort
        );
    }

    #[test]
    fn should_reject_when_riff_magic_missing() {
        let mut bytes = minimal_wav();
        bytes[0] = b'X';
        assert_eq!(WavDecoder::parse(&bytes).unwrap_err(), WavError::BadRiff);
    }

    #[test]
    fn should_reject_when_wave_magic_missing() {
        let mut bytes = minimal_wav();
        bytes[8] = b'X';
        assert_eq!(WavDecoder::parse(&bytes).unwrap_err(), WavError::BadWave);
    }

    #[test]
    fn should_reject_when_fmt_missing() {
        let bytes = wav_file(&[], &[0x00, 0x80]);
        assert_eq!(WavDecoder::parse(&bytes).unwrap_err(), WavError::MissingFmt);
    }

    #[test]
    fn should_reject_when_data_missing() {
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(&fmt_chunk(1, 1, 8_000, 16));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        assert_eq!(WavDecoder::parse(&out).unwrap_err(), WavError::MissingData);
    }

    #[test]
    fn should_reject_when_fmt_chunk_truncated() {
        // An 8-byte `fmt ` body — the size field says 8 (< 16).
        let short_fmt = chunk(b"fmt ", &fmt_body(1, 1, 8_000, 16)[..8]);
        let bytes = wav_file(&[short_fmt], &[0x00, 0x80]);
        assert_eq!(
            WavDecoder::parse(&bytes).unwrap_err(),
            WavError::TruncatedFmt
        );
    }

    #[test]
    fn should_reject_when_format_tag_not_pcm() {
        // 3 = IEEE float, 0xFFFE = WAVE_FORMAT_EXTENSIBLE, 0 = unknown.
        for tag in [3u16, 0xFFFE, 0] {
            let bytes = wav_file(&[fmt_chunk(tag, 1, 8_000, 16)], &[0x00, 0x80]);
            assert_eq!(
                WavDecoder::parse(&bytes).unwrap_err(),
                WavError::UnsupportedFormat
            );
        }
    }

    #[test]
    fn should_reject_invalid_format_fields_when_zero() {
        // Zero channels.
        let bytes = wav_file(&[fmt_chunk(1, 0, 8_000, 16)], &[0x00]);
        assert_eq!(
            WavDecoder::parse(&bytes).unwrap_err(),
            WavError::InvalidFormat
        );
        // Zero sample rate.
        let bytes = wav_file(&[fmt_chunk(1, 1, 0, 16)], &[0x00]);
        assert_eq!(
            WavDecoder::parse(&bytes).unwrap_err(),
            WavError::InvalidFormat
        );
        // Zero bit depth.
        let bytes = wav_file(&[fmt_chunk(1, 1, 8_000, 0)], &[0x00]);
        assert_eq!(
            WavDecoder::parse(&bytes).unwrap_err(),
            WavError::InvalidFormat
        );
    }

    #[test]
    fn should_reject_when_bit_depth_unsupported() {
        // 12 and 64 bits ride outside the v0 set {8, 16, 24, 32}.
        for bits in [12u16, 64] {
            let bytes = wav_file(&[fmt_chunk(1, 1, 8_000, bits)], &[0x00]);
            assert_eq!(
                WavDecoder::parse(&bytes).unwrap_err(),
                WavError::UnsupportedBitDepth
            );
        }
    }

    #[test]
    fn should_allow_an_empty_data_chunk() {
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 16)], &[])).expect("valid wav");
        assert_eq!(wav.frame_count(), 0);
        assert_eq!(wav.duration(), 0.0);
        assert!(wav.pcm().is_empty());
        assert!(wav.to_f32_samples().is_empty());
    }

    #[test]
    fn should_floor_frame_count_when_data_is_not_frame_aligned() {
        // 16-bit stereo: 6 bytes = 1 whole frame + 2 stray bytes.
        let wav = WavDecoder::parse(&wav_file(
            &[fmt_chunk(1, 2, 8_000, 16)],
            &[0, 1, 2, 3, 4, 5],
        ))
        .expect("valid wav");
        assert_eq!(wav.frame_count(), 1);
        // Sample-level floor: 6 bytes / 2 = 3 samples.
        assert_eq!(wav.to_f32_samples().len(), 3);
    }

    #[test]
    fn should_normalize_8bit_unsigned_samples_when_converting() {
        let wav = WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 8)], &[0, 128, 255]))
            .expect("valid wav");
        let samples = wav.to_f32_samples();
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0], -1.0);
        assert_eq!(samples[1], 0.0);
        assert_eq!(samples[2], 127.0 / 128.0);
    }

    #[test]
    fn should_normalize_16bit_signed_samples_when_converting() {
        let data = [-32768i16, -1, 0, 32767]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>();
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 16)], &data)).expect("valid wav");
        let samples = wav.to_f32_samples();
        assert_eq!(samples, vec![-1.0, -1.0 / 32768.0, 0.0, 32767.0 / 32768.0]);
    }

    #[test]
    fn should_normalize_24bit_signed_samples_when_converting() {
        // -1 (0xFFFFFF), 0 (0x000000), max (0x7FFFFF) — little-endian.
        let data = [0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x7F];
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 24)], &data)).expect("valid wav");
        let samples = wav.to_f32_samples();
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0], -1.0 / 8388608.0);
        assert_eq!(samples[1], 0.0);
        assert_eq!(samples[2], 8388607.0 / 8388608.0);
    }

    #[test]
    fn should_normalize_32bit_signed_samples_when_converting() {
        let data = [-2147483648i32, 2147483647]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>();
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 32)], &data)).expect("valid wav");
        let samples = wav.to_f32_samples();
        assert_eq!(samples, vec![-1.0, 2147483647.0 / 2147483648.0]);
    }

    #[test]
    fn should_feed_the_element_metadata_seam_when_wired() {
        // The D167 consumer-driven clock: the decoder's duration feeds
        // `note_metadata`; the element decides the posture + the events.
        let data = vec![0u8; 16_000]; // 1.0 s at 8 kHz mono 16-bit.
        let wav =
            WavDecoder::parse(&wav_file(&[fmt_chunk(1, 1, 8_000, 16)], &data)).expect("valid wav");
        let mut element = MediaElement::new(MediaKind::Audio);
        element.set_src("tone.wav");
        element.note_metadata(Some(wav.duration()));
        assert_eq!(element.state(), PlaybackState::Paused);
        assert_eq!(element.duration(), Some(1.0));
        assert_eq!(element.current_time(), 0.0);
    }
}
