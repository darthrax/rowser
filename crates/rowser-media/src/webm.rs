//! WebM (EBML/Matroska) container demux v0 (leg 185 — the Phase 5
//! decoder/output leg's container layer, D193): the pure parse layer of
//! the WebM demux — the D168→D171 layering shape's container companion
//! (the WAV decoder's sibling) and the D186→D188 pure-layer-first shape's
//! container seat.
//!
//! The v0 scope is the container metadata the element's metadata seam
//! consumes: the EBML header (the DocType gate) + the Segment's `Info`
//! (the `TimestampScale` + the `Duration` — the seconds conversion the
//! element rides) + the `Tracks` block (the track records — the type /
//! codec / audio-rate / channels / pixel-dimension surface the decode
//! legs pair against). The cluster payload walk rides a later leg (the
//! decode leg owns it); the v0 walk stops at the first Cluster (the
//! `Info`/`Tracks` blocks always precede it in the real shape — the
//! measured ffmpeg output grounds the rule).
//!
//! The parse is fail-closed (the D56/D57 posture — [`WebmError`]): the
//! unknown-size sentinel rides the spec's all-ones rule; a declared size
//! past the input, an unsupported float width, an all-zero ID, and a
//! non-UTF-8 string all fail closed as [`WebmError::Malformed`]; a zero
//! timestamp scale and a negative/non-finite duration fail closed on
//! their own bands.
//!
//! Zero dependencies (the crate stays dependency-free — the cpal output
//! and the FLAC/MP3/Ogg/Opus decoders ride later legs per the plan §2
//! crate table's Tier-A reservation; the container parse is our code
//! per the Tier-C posture).
//!
//! # Examples
//!
//! ```
//! use rowser_media::webm::WebmDemux;
//!
//! // The fixture builders ride hidden (the D168/D186 hand-built-bytes shape).
//! # fn id_bytes(id: u64) -> Vec<u8> {
//! #     let width = (1u32..=8).find(|&w| id < (1u64 << (7 * (w + 1)))).expect("fits");
//! #     (0..width).rev().map(|s| (id >> (8 * s)) as u8).collect()
//! # }
//! # fn size_bytes(value: usize) -> Vec<u8> {
//! #     let value = value as u64;
//! #     let width = (1u32..=8).find(|&w| value < (1u64 << (7 * w)) - 1).expect("fits");
//! #     let marker = 1u8 << (8 - width);
//! #     let mut out = vec![(value >> (8 * (width - 1))) as u8 | marker];
//! #     out.extend((0..width - 1).rev().map(|s| (value >> (8 * s)) as u8));
//! #     out
//! # }
//! # fn el(id: u64, body: &[u8]) -> Vec<u8> {
//! #     let mut out = id_bytes(id);
//! #     out.extend_from_slice(&size_bytes(body.len()));
//! #     out.extend_from_slice(body);
//! #     out
//! # }
//! # fn uint_el(id: u64, value: u64) -> Vec<u8> {
//! #     let bytes = if value == 0 { vec![0] } else { value.to_be_bytes().to_vec() };
//! #     let first = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
//! #     el(id, &bytes[first..])
//! # }
//! # fn string_el(id: u64, s: &str) -> Vec<u8> { el(id, s.as_bytes()) }
//! # fn f64_el(id: u64, v: f64) -> Vec<u8> { el(id, &v.to_be_bytes()) }
//! # let mut header = uint_el(0x4286, 1);
//! # header.extend_from_slice(&string_el(0x4282, "webm"));
//! # let ebml = el(0x1A45DFA3, &header);
//! # let mut info = uint_el(0x2AD7B1, 1_000_000);
//! # info.extend_from_slice(&f64_el(0x4489, 1000.0));
//! # let info = el(0x1549A966, &info);
//! # let segment = el(0x18538067, &info);
//! let bytes = [ebml, segment].concat();
//!
//! let webm = WebmDemux::parse(&bytes).expect("the minimal WebM parses");
//! assert_eq!(webm.duration(), Some(1.0));
//! assert!(webm.tracks().is_empty());
//! ```

use std::fmt;

// --- the element IDs the v0 walk reads (the measured ffmpeg token shape
// grounds the set — the DocType/Info/Tracks/TrackEntry family + the
// audio/video child fields).

const ID_EBML_HEADER: u64 = 0x1A45_DFA3;
const ID_SEGMENT: u64 = 0x1853_8067;
const ID_INFO: u64 = 0x1549_A966;
const ID_TRACKS: u64 = 0x1654_AE6B;
const ID_CLUSTER: u64 = 0x1F43_B675;
const ID_DOC_TYPE: u64 = 0x4282;
const ID_TIMESTAMP_SCALE: u64 = 0x2AD7B1;
const ID_DURATION: u64 = 0x4489;
const ID_TRACK_ENTRY: u64 = 0xAE;
const ID_TRACK_TYPE: u64 = 0x83;
const ID_CODEC_ID: u64 = 0x86;
const ID_AUDIO: u64 = 0xE1;
const ID_VIDEO: u64 = 0xE0;
const ID_SAMPLE_RATE: u64 = 0xB5;
const ID_CHANNELS: u64 = 0x9F;
const ID_PIXEL_WIDTH: u64 = 0xB0;
const ID_PIXEL_HEIGHT: u64 = 0xBA;

/// The spec's default timestamp scale (nanoseconds per tick — the
/// `TimestampScale` element absent's fallback).
const DEFAULT_TIMESTAMP_SCALE: u64 = 1_000_000;

const NANOSECONDS_PER_SECOND: f64 = 1e9;

/// Why a WebM resource could not be demuxed (the fail-closed D56/D57
/// posture — a failed demux never becomes a partial parse; the taxonomy
/// carries the variant names — the WavError shape).
#[derive(Debug)]
pub enum WebmError {
    /// The resource carried no bytes.
    Empty,
    /// The container is structurally malformed: an element ID too wide
    /// to be valid (the all-zero start byte), a data-size width past the
    /// 8-byte cap, an unsupported float width (the v0 float gate rides
    /// the 4/8-byte widths — the float128 shape fails closed), a uint
    /// value past the 8-byte cap, or a non-UTF-8 string.
    Malformed,
    /// A declared size rides past the input (a truncated element, a
    /// master body that overshoots the resource, or a size that does
    /// not fit the platform's index width).
    Truncated,
    /// The resource carries no EBML header element (a bad start magic
    /// or a truncated header).
    MissingHeader,
    /// The EBML header carries no `DocType` or a DocType outside the
    /// known set (`webm`/`matroska`, ASCII case-insensitive).
    InvalidDocType,
    /// The EBML header rides no `Segment` element.
    MissingSegment,
    /// The `Info` block carries a zero `TimestampScale` — the duration
    /// division fails closed on the zero scale.
    InvalidScale,
    /// The `Info` block carries a negative or non-finite `Duration`.
    InvalidDuration,
}

impl fmt::Display for WebmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the media resource is empty"),
            Self::Malformed => {
                f.write_str("the WebM container is malformed (an invalid element shape)")
            }
            Self::Truncated => f.write_str(
                "the WebM container is truncated (a declared size rides past the input)",
            ),
            Self::MissingHeader => f.write_str("the WebM container carries no EBML header"),
            Self::InvalidDocType => {
                f.write_str("the WebM container carries an invalid or absent DocType")
            }
            Self::MissingSegment => f.write_str("the WebM container carries no Segment element"),
            Self::InvalidScale => f.write_str("the WebM Info block carries a zero TimestampScale"),
            Self::InvalidDuration => f.write_str("the WebM Info block carries an invalid Duration"),
        }
    }
}

impl std::error::Error for WebmError {}

/// One track's declared type (the `TrackType` numeric vocabulary —
/// 1 video / 2 audio / 3 complex; an absent or unlisted token rides
/// [`WebmTrackType::Unknown`] with the raw value).
#[derive(Debug, Clone, PartialEq)]
pub enum WebmTrackType {
    /// The track carries video (the `TrackType` 1).
    Video,
    /// The track carries audio (the `TrackType` 2).
    Audio,
    /// The track carries a complex container (the `TrackType` 3).
    Complex,
    /// The token is absent or unlisted — the raw value rides.
    Unknown(u64),
}

/// One track's demuxed record (the D186 cue-record shape's sibling —
/// the pub fields ride; the decode legs pair the codec token against
/// their decoder dispatch).
#[derive(Debug, Clone, PartialEq)]
pub struct WebmTrack {
    /// The declared track type (the `TrackType` token).
    pub track_type: WebmTrackType,
    /// The codec identifier (the `CodecID` string — empty when the
    /// element is absent; the real shape rides tokens like `V_VP8` /
    /// `A_OPUS`).
    pub codec_id: String,
    /// The audio sampling frequency in hertz (the `SamplingFrequency`
    /// float — `None` when absent).
    pub sample_rate: Option<f64>,
    /// The audio channel count (the `Channels` uint — `None` when
    /// absent).
    pub channels: Option<u64>,
    /// The video pixel width (the `PixelWidth` uint — `None` when
    /// absent).
    pub pixel_width: Option<u64>,
    /// The video pixel height (the `PixelHeight` uint — `None` when
    /// absent).
    pub pixel_height: Option<u64>,
}

/// The demuxed WebM resource (the pure parse layer's output — the
/// container metadata the element's metadata seam consumes): the
/// DocType + the timestamp scale + the duration in seconds + the track
/// records.
///
/// See the [module documentation](self) for the v0 walk shape (the
/// stop-at-Cluster rule + the fail-closed posture).
#[derive(Debug)]
pub struct WebmDemux {
    doc_type: String,
    timestamp_scale: u64,
    duration: Option<f64>,
    tracks: Vec<WebmTrack>,
}

impl WebmDemux {
    /// Parses a WebM (EBML/Matroska) resource into the demuxed record.
    ///
    /// The walk: the EBML header (the DocType gate) → the Segment → the
    /// `Info` block (the scale + the duration) + the `Tracks` block
    /// (the track records) — stopping at the first Cluster (the v0
    /// shape — the cluster payload walk rides the decode leg). Every
    /// failure rides [`WebmError`] (the fail-closed posture — the
    /// module doc carries the bands).
    pub fn parse(bytes: &[u8]) -> Result<Self, WebmError> {
        if bytes.is_empty() {
            return Err(WebmError::Empty);
        }
        let mut reader = Reader::new(bytes);

        // 1. The EBML header (the DocType gate).
        let id = reader.read_id()?;
        if id != ID_EBML_HEADER {
            return Err(WebmError::MissingHeader);
        }
        let doc_type = parse_ebml_header(&mut reader)?
            .ok_or(WebmError::InvalidDocType)
            .and_then(gate_doc_type)?;

        // 2. The Segment (the Info + Tracks walk — the Cluster stop).
        if reader.is_eof() {
            return Err(WebmError::MissingSegment);
        }
        let id = reader.read_id()?;
        if id != ID_SEGMENT {
            return Err(WebmError::MissingSegment);
        }
        let mut state = ParseState::new();
        walk_segment(&mut reader, &mut state)?;

        // 3. The duration conversion (the walk gated the bands — the
        // product rides the scale; a non-finite product fails closed).
        let duration = state
            .duration_raw
            .map(|value| {
                let seconds = value * (state.timestamp_scale as f64) / NANOSECONDS_PER_SECOND;
                if !seconds.is_finite() {
                    Err(WebmError::InvalidDuration)
                } else {
                    Ok(seconds)
                }
            })
            .transpose()?;

        Ok(Self {
            doc_type,
            timestamp_scale: state.timestamp_scale,
            duration,
            tracks: state.tracks,
        })
    }

    /// The container's DocType (the gate accepted `webm`/`matroska`,
    /// ASCII case-insensitive — the record rides the token verbatim).
    pub fn doc_type(&self) -> &str {
        &self.doc_type
    }

    /// The duration in seconds (`None` — the resource carries no
    /// `Duration` element; the streaming shape — the element's metadata
    /// seam takes `None` and the seek gate fail-closes).
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// The timestamp scale in nanoseconds (the spec's default 1 MHz
    /// rides when the `TimestampScale` element is absent).
    pub fn timestamp_scale(&self) -> u64 {
        self.timestamp_scale
    }

    /// The track records in tree order (the empty set rides a
    /// Trackless resource — the honest shape).
    pub fn tracks(&self) -> &[WebmTrack] {
        &self.tracks
    }
}

/// The walk's accumulated state (the ParseState shape — the Info bands
/// gate inside the walk; the duration conversion rides the parse tail).
struct ParseState {
    timestamp_scale: u64,
    duration_raw: Option<f64>,
    tracks: Vec<WebmTrack>,
}

impl ParseState {
    fn new() -> Self {
        Self {
            timestamp_scale: DEFAULT_TIMESTAMP_SCALE,
            duration_raw: None,
            tracks: Vec::new(),
        }
    }
}

/// The EBML header's body walk: the DocType extraction (the other
/// children skip by size). The header rides no unknown size in the real
/// shape — the sentinel fails closed as [`WebmError::Truncated`].
fn parse_ebml_header(reader: &mut Reader<'_>) -> Result<Option<String>, WebmError> {
    let body = match reader.read_data_size()? {
        DataSize::Known(size) => reader.take_indexed(size)?,
        DataSize::Unknown => return Err(WebmError::Truncated),
    };
    let mut sub = Reader::new(body);
    let mut doc_type = None;
    while !sub.is_eof() {
        let id = sub.read_id()?;
        if id == ID_DOC_TYPE {
            doc_type = Some(sub.read_string()?);
        } else {
            skip_sub(&mut sub)?;
        }
    }
    Ok(doc_type)
}

/// The DocType gate: the known set rides (ASCII case-insensitive);
/// anything else fails closed.
fn gate_doc_type(doc_type: String) -> Result<String, WebmError> {
    let folded = doc_type.to_ascii_lowercase();
    if folded == "webm" || folded == "matroska" {
        Ok(doc_type)
    } else {
        Err(WebmError::InvalidDocType)
    }
}

/// The Segment walk: the Info + Tracks blocks ride; the first Cluster
/// stops the walk (the v0 shape — the payload region begins); an
/// unknown-size child the v0 shape cannot skip stops it honestly.
fn walk_segment(reader: &mut Reader<'_>, state: &mut ParseState) -> Result<(), WebmError> {
    let segment_end = match reader.read_data_size()? {
        DataSize::Known(size) => reader.take_end_indexed(size)?,
        DataSize::Unknown => reader.bytes.len(),
    };
    while reader.pos < segment_end {
        let id = reader.read_id()?;
        match id {
            ID_INFO => walk_info(reader, state)?,
            ID_TRACKS => walk_tracks(reader, state)?,
            ID_CLUSTER => break,
            _ => match reader.read_data_size()? {
                DataSize::Known(size) => {
                    reader.take_indexed(size)?;
                }
                DataSize::Unknown => break,
            },
        }
    }
    Ok(())
}

/// The Info block walk: the timestamp scale + the duration (the bands
/// gate inside — the zero scale + the negative/non-finite duration fail
/// closed on their own variants).
fn walk_info(reader: &mut Reader<'_>, state: &mut ParseState) -> Result<(), WebmError> {
    let body = read_master_body(reader)?;
    let mut sub = Reader::new(body);
    while !sub.is_eof() {
        let id = sub.read_id()?;
        match id {
            ID_TIMESTAMP_SCALE => {
                let scale = sub.read_uint()?;
                if scale == 0 {
                    return Err(WebmError::InvalidScale);
                }
                state.timestamp_scale = scale;
            }
            ID_DURATION => {
                let value = sub.read_float()?;
                if !value.is_finite() || value < 0.0 {
                    return Err(WebmError::InvalidDuration);
                }
                state.duration_raw = Some(value);
            }
            _ => skip_sub(&mut sub)?,
        }
    }
    Ok(())
}

/// The Tracks block walk: every TrackEntry rides into the record list
/// (tree order); the other children skip by size.
fn walk_tracks(reader: &mut Reader<'_>, state: &mut ParseState) -> Result<(), WebmError> {
    let body = read_master_body(reader)?;
    let mut sub = Reader::new(body);
    while !sub.is_eof() {
        let id = sub.read_id()?;
        if id == ID_TRACK_ENTRY {
            state.tracks.push(walk_track_entry(&mut sub)?);
        } else {
            skip_sub(&mut sub)?;
        }
    }
    Ok(())
}

/// One TrackEntry walk: the type/codec/audio/video fields ride; the
/// absent TrackType rides [`WebmTrackType::Unknown`] (the honest shape
/// — the track record exists, the type is unknown).
fn walk_track_entry(reader: &mut Reader<'_>) -> Result<WebmTrack, WebmError> {
    let body = read_master_body(reader)?;
    let mut sub = Reader::new(body);
    let mut track = WebmTrack {
        track_type: WebmTrackType::Unknown(0),
        codec_id: String::new(),
        sample_rate: None,
        channels: None,
        pixel_width: None,
        pixel_height: None,
    };
    while !sub.is_eof() {
        let id = sub.read_id()?;
        match id {
            ID_TRACK_TYPE => {
                track.track_type = match sub.read_uint()? {
                    1 => WebmTrackType::Video,
                    2 => WebmTrackType::Audio,
                    3 => WebmTrackType::Complex,
                    other => WebmTrackType::Unknown(other),
                };
            }
            ID_CODEC_ID => track.codec_id = sub.read_string()?,
            ID_AUDIO => {
                let body = read_master_body(&mut sub)?;
                let mut audio = Reader::new(body);
                while !audio.is_eof() {
                    let id = audio.read_id()?;
                    match id {
                        ID_SAMPLE_RATE => track.sample_rate = Some(audio.read_float()?),
                        ID_CHANNELS => track.channels = Some(audio.read_uint()?),
                        _ => skip_sub(&mut audio)?,
                    }
                }
            }
            ID_VIDEO => {
                let body = read_master_body(&mut sub)?;
                let mut video = Reader::new(body);
                while !video.is_eof() {
                    let id = video.read_id()?;
                    match id {
                        ID_PIXEL_WIDTH => track.pixel_width = Some(video.read_uint()?),
                        ID_PIXEL_HEIGHT => track.pixel_height = Some(video.read_uint()?),
                        _ => skip_sub(&mut video)?,
                    }
                }
            }
            _ => skip_sub(&mut sub)?,
        }
    }
    Ok(track)
}

/// Reads a master element's body (the declared size required — an
/// unknown-size master cannot be walked in v0 and fails closed).
fn read_master_body<'a>(reader: &mut Reader<'a>) -> Result<&'a [u8], WebmError> {
    match reader.read_data_size()? {
        DataSize::Known(size) => reader.take_indexed(size),
        DataSize::Unknown => Err(WebmError::Truncated),
    }
}

/// Skips one child element (the known size rides; the unknown-size
/// child of a walked master fails closed).
fn skip_sub(reader: &mut Reader<'_>) -> Result<(), WebmError> {
    match reader.read_data_size()? {
        DataSize::Known(size) => {
            reader.take_indexed(size)?;
            Ok(())
        }
        DataSize::Unknown => Err(WebmError::Truncated),
    }
}

/// The EBML data size: the known value or the spec's all-ones unknown
/// sentinel (private — the parse surface never rides it).
#[derive(Debug)]
enum DataSize {
    Known(u64),
    Unknown,
}

/// The byte-width of a variable-size integer at its first byte (the
/// leading-zero count + 1 — the spec's VINT rule; the all-zero start
/// byte rides the 9-width the callers fail closed on).
fn vint_width(first: u8) -> u32 {
    first.leading_zeros() + 1
}

/// The bounds-checked byte reader over the resource (every read fails
/// closed [`WebmError::Truncated`] past the input).
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// The next element ID (the marker bits ride — the ID is the full
    /// byte sequence; the width past the 8-byte cap fails closed).
    fn read_id(&mut self) -> Result<u64, WebmError> {
        let width = self.peek_width()?;
        let body = self.take(width as usize)?;
        let mut id = 0u64;
        for &byte in body {
            id = (id << 8) | u64::from(byte);
        }
        Ok(id)
    }

    /// The next data size (the marker bits strip; the all-ones value
    /// rides [`DataSize::Unknown`]).
    fn read_data_size(&mut self) -> Result<DataSize, WebmError> {
        let width = self.peek_width()?;
        let body = self.take(width as usize)?;
        let value_bits = 7 * width;
        let mask = (1u64 << value_bits) - 1;
        let mut value = 0u64;
        for &byte in body {
            value = (value << 8) | u64::from(byte);
        }
        value &= mask;
        if value == mask {
            Ok(DataSize::Unknown)
        } else {
            Ok(DataSize::Known(value))
        }
    }

    /// The next unsigned integer value (the 8-byte cap rides; the
    /// unknown-size sentinel fails closed).
    fn read_uint(&mut self) -> Result<u64, WebmError> {
        match self.read_data_size()? {
            DataSize::Known(size) if size <= 8 => {
                let body = self.take(size as usize)?;
                let mut value = 0u64;
                for &byte in body {
                    value = (value << 8) | u64::from(byte);
                }
                Ok(value)
            }
            _ => Err(WebmError::Malformed),
        }
    }

    /// The next float value (the v0 gate rides the 4/8-byte widths —
    /// the float128 shape + the unknown size fail closed).
    fn read_float(&mut self) -> Result<f64, WebmError> {
        match self.read_data_size()? {
            DataSize::Known(4) => {
                let body = self.take(4)?;
                let mut raw = [0u8; 4];
                raw.copy_from_slice(body);
                Ok(f64::from(f32::from_be_bytes(raw)))
            }
            DataSize::Known(8) => {
                let body = self.take(8)?;
                let mut raw = [0u8; 8];
                raw.copy_from_slice(body);
                Ok(f64::from_be_bytes(raw))
            }
            _ => Err(WebmError::Malformed),
        }
    }

    /// The next UTF-8 string (the non-UTF-8 body fails closed).
    fn read_string(&mut self) -> Result<String, WebmError> {
        match self.read_data_size()? {
            DataSize::Known(size) => {
                let body = self.take_indexed(size)?;
                String::from_utf8(body.to_vec()).map_err(|_| WebmError::Malformed)
            }
            DataSize::Unknown => Err(WebmError::Malformed),
        }
    }

    /// The width at the current position (the EOF read fails closed;
    /// the all-zero start byte — the 9-width — fails closed).
    fn peek_width(&mut self) -> Result<u32, WebmError> {
        let first = *self.bytes.get(self.pos).ok_or(WebmError::Truncated)?;
        let width = vint_width(first);
        if width > 8 {
            return Err(WebmError::Malformed);
        }
        Ok(width)
    }

    /// Takes `len` bytes at the position (the bounds fail closed).
    fn take(&mut self, len: usize) -> Result<&'a [u8], WebmError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(WebmError::Truncated)?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Takes `size` bytes with the platform-width conversion (the size
    /// past the index width fails closed as [`WebmError::Truncated`]).
    fn take_indexed(&mut self, size: u64) -> Result<&'a [u8], WebmError> {
        let size = usize::try_from(size).map_err(|_| WebmError::Truncated)?;
        self.take(size)
    }

    /// The index past the next `size` bytes at the position (the
    /// segment-end shape — the platform-width conversion fails closed).
    fn take_end_indexed(&mut self, size: u64) -> Result<usize, WebmError> {
        let size = usize::try_from(size).map_err(|_| WebmError::Truncated)?;
        self.pos
            .checked_add(size)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(WebmError::Truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::{WebmDemux, WebmTrackType};

    // --- fixture builders (the D168/D186 hand-built-bytes shape — FS-free) ---

    /// The EBML element ID bytes at the minimal width (the width rides
    /// the first byte's leading-zero count — the spec's VINT rule; the
    /// ID keeps its marker bits).
    fn id_bytes(id: u64) -> Vec<u8> {
        let width = (1u32..=8)
            .find(|&w| id < (1u64 << (7 * (w + 1))))
            .expect("the v0 ID set fits the 8-byte width");
        (0..width).rev().map(|s| (id >> (8 * s)) as u8).collect()
    }

    /// The data-size bytes at the minimal known width (the all-ones
    /// sentinel never rides a known size — the width-`w` value space is
    /// `0..2^(7w)-2`).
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

    /// The unknown-size sentinel at the given width (the all-ones value
    /// bits — the spec's unknown shape).
    fn unknown_size(width: u32) -> Vec<u8> {
        let marker = 1u8 << (8 - width);
        let first = marker | ((1u8 << (8 - width)) - 1);
        let mut out = vec![first];
        out.extend(std::iter::repeat_n(0xFF, width as usize - 1));
        out
    }

    /// A big-endian unsigned integer value at the minimal byte shape
    /// (the EBML uint rides the value's bytes — no leading zeros; zero
    /// rides one zero byte).
    fn uint_body(value: u64) -> Vec<u8> {
        if value == 0 {
            return vec![0];
        }
        let bytes = value.to_be_bytes();
        let first = bytes.iter().position(|&b| b != 0).expect("non-zero");
        bytes[first..].to_vec()
    }

    /// One EBML element: the ID + the known data size + the body.
    fn el(id: u64, body: &[u8]) -> Vec<u8> {
        let mut out = id_bytes(id);
        out.extend_from_slice(&size_bytes(body.len()));
        out.extend_from_slice(body);
        out
    }

    fn uint_el(id: u64, value: u64) -> Vec<u8> {
        el(id, &uint_body(value))
    }

    fn string_el(id: u64, s: &str) -> Vec<u8> {
        el(id, s.as_bytes())
    }

    fn f64_el(id: u64, v: f64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }

    /// The default timestamp scale (nanoseconds — the spec's default).
    const TS_SCALE: u64 = 1_000_000;

    /// The fixture WebM with the given Segment children (the EBML header
    /// with the `webm` DocType + the Segment wrapper ride).
    fn webm_with_segment_children(children: &[u8]) -> Vec<u8> {
        let mut header = uint_el(0x4286, 1); // EBMLVersion
        header.extend_from_slice(&string_el(0x4282, "webm")); // DocType
        let ebml = el(0x1A45DFA3, &header);
        let segment = el(0x18538067, children);
        [ebml, segment].concat()
    }

    /// The `Info` block: the 1 MHz scale + the 1000.0 duration (the
    /// 1.0-second shape at the measured ffmpeg token shape — the f64
    /// Duration rides).
    fn info_one_second() -> Vec<u8> {
        let mut body = uint_el(0x2AD7B1, TS_SCALE);
        body.extend_from_slice(&f64_el(0x4489, 1000.0));
        el(0x1549A966, &body)
    }

    /// One audio TrackEntry: A_OPUS, 8 kHz, 2 channels (the measured
    /// ffmpeg token shape — the TrackType 2 rides).
    fn audio_track_entry() -> Vec<u8> {
        let mut audio = uint_el(0x9F, 2); // Channels
        audio.extend_from_slice(&f64_el(0xB5, 8000.0)); // SamplingFrequency
        let audio = el(0xE1, &audio);
        let mut entry = uint_el(0xD7, 1); // TrackNumber
        entry.extend_from_slice(&string_el(0x86, "A_OPUS")); // CodecID
        entry.extend_from_slice(&uint_el(0x83, 2)); // TrackType = audio
        entry.extend_from_slice(&audio);
        el(0xAE, &entry)
    }

    /// One video TrackEntry: V_VP8, 640×360 (the TrackType 1 rides).
    fn video_track_entry() -> Vec<u8> {
        let mut video = uint_el(0xB0, 640); // PixelWidth
        video.extend_from_slice(&uint_el(0xBA, 360)); // PixelHeight
        let video = el(0xE0, &video);
        let mut entry = uint_el(0xD7, 2); // TrackNumber
        entry.extend_from_slice(&string_el(0x86, "V_VP8")); // CodecID
        entry.extend_from_slice(&uint_el(0x83, 1)); // TrackType = video
        entry.extend_from_slice(&video);
        el(0xAE, &entry)
    }

    /// The full fixture: the header + the Segment (the Info + the audio
    /// track) + a Cluster carrying a junk child + a trailing lone `0x00`
    /// byte that fails the parse if the walk ever rode past the first
    /// Cluster (the stop-rule discriminator — the real file's Cues-after-
    /// Cluster shape rides the same rule).
    fn fixture_webm() -> Vec<u8> {
        let mut children = info_one_second();
        children.extend_from_slice(&el(0x1654AE6B, &audio_track_entry()));
        let mut cluster = el(0xEC, b"\x01\x02\x03"); // an unknown child inside the Cluster
        cluster.extend_from_slice(&uint_el(0xE7, 0));
        children.extend_from_slice(&el(0x1F43B675, &cluster));
        children.push(0x00); // the trailing discriminator (width 9 — Malformed if walked)
        webm_with_segment_children(&children)
    }

    // --- the parse vectors ---

    #[test]
    fn should_parse_a_minimal_webm_and_report_the_duration_and_tracks() {
        let webm = WebmDemux::parse(&fixture_webm()).expect("the fixture parses");
        assert_eq!(webm.doc_type(), "webm");
        assert_eq!(webm.duration(), Some(1.0));
        assert_eq!(webm.timestamp_scale(), TS_SCALE);
        assert_eq!(webm.tracks().len(), 1);
        let track = &webm.tracks()[0];
        assert!(matches!(track.track_type, WebmTrackType::Audio));
        assert_eq!(track.codec_id, "A_OPUS");
        assert_eq!(track.channels, Some(2));
        assert_eq!(track.sample_rate, Some(8000.0));
        assert_eq!(track.pixel_width, None);
        assert_eq!(track.pixel_height, None);
    }

    #[test]
    fn should_parse_a_video_track_with_its_dimensions() {
        let mut children = info_one_second();
        children.extend_from_slice(&el(0x1654AE6B, &video_track_entry()));
        let webm =
            WebmDemux::parse(&webm_with_segment_children(&children)).expect("the fixture parses");
        assert_eq!(webm.tracks().len(), 1);
        let track = &webm.tracks()[0];
        assert!(matches!(track.track_type, WebmTrackType::Video));
        assert_eq!(track.codec_id, "V_VP8");
        assert_eq!(track.pixel_width, Some(640));
        assert_eq!(track.pixel_height, Some(360));
        assert_eq!(track.channels, None);
        assert_eq!(track.sample_rate, None);
    }

    #[test]
    fn should_default_the_timestamp_scale_when_the_element_is_absent() {
        // The spec's default: 1 MHz (nanoseconds) — the duration rides
        // the default scale when the element is absent.
        let mut body = f64_el(0x4489, 1000.0); // Duration only
        body = el(0x1549A966, &body);
        let webm =
            WebmDemux::parse(&webm_with_segment_children(&body)).expect("the fixture parses");
        assert_eq!(webm.timestamp_scale(), TS_SCALE);
        assert_eq!(webm.duration(), Some(1.0));
    }

    #[test]
    fn should_report_an_unknown_duration_when_the_element_is_absent() {
        // The streaming shape: no Duration element rides no duration —
        // the element's metadata seam takes `None` (the seek gate
        // fail-closes on the unknown duration — the D168 posture).
        let mut body = uint_el(0x2AD7B1, TS_SCALE); // scale only
        body = el(0x1549A966, &body);
        let webm =
            WebmDemux::parse(&webm_with_segment_children(&body)).expect("the fixture parses");
        assert_eq!(webm.duration(), None);
    }

    #[test]
    fn should_accept_the_matroska_doc_type() {
        let mut header = uint_el(0x4286, 1);
        header.extend_from_slice(&string_el(0x4282, "matroska"));
        let ebml = el(0x1A45DFA3, &header);
        let segment = el(0x18538067, &info_one_second());
        let webm = WebmDemux::parse(&[ebml, segment].concat()).expect("the fixture parses");
        assert_eq!(webm.doc_type(), "matroska");
    }

    #[test]
    fn should_skip_unknown_children_by_size() {
        // The real files carry unknown child IDs everywhere (the measured
        // ffmpeg output rides 0xEC/0x9C/0x88/... shapes); the v0 walk
        // skips them by their declared size.
        let mut info = uint_el(0x2AD7B1, TS_SCALE);
        info.extend_from_slice(&el(0xEC, b"\x01\x02\x03")); // unknown, known size
        info.extend_from_slice(&f64_el(0x4489, 1000.0));
        let mut entry = uint_el(0xD7, 1);
        entry.extend_from_slice(&el(0x9C, b"\x05")); // unknown inside the TrackEntry
        entry.extend_from_slice(&string_el(0x86, "A_OPUS"));
        entry.extend_from_slice(&uint_el(0x83, 2));
        let tracks = el(0x1654AE6B, &el(0xAE, &entry));
        let info_block = el(0x1549A966, &info);
        let children = [&info_block[..], &tracks[..]].concat();
        let webm =
            WebmDemux::parse(&webm_with_segment_children(&children)).expect("the fixture parses");
        assert_eq!(webm.duration(), Some(1.0));
        assert_eq!(webm.tracks().len(), 1);
        assert_eq!(webm.tracks()[0].codec_id, "A_OPUS");
    }

    #[test]
    fn should_handle_an_unknown_size_segment() {
        // The spec's unknown shape: the all-ones sentinel at the segment
        // level — the walk rides to the input end (the stop rule still
        // ends it at the first Cluster).
        let mut children = info_one_second();
        children.extend_from_slice(&el(0x1F43B675, &uint_el(0xE7, 0)));
        let mut header = uint_el(0x4286, 1);
        header.extend_from_slice(&string_el(0x4282, "webm"));
        let ebml = el(0x1A45DFA3, &header);
        let mut segment = id_bytes(0x18538067);
        segment.extend_from_slice(&unknown_size(1));
        segment.extend_from_slice(&children);
        let webm = WebmDemux::parse(&[ebml, segment].concat()).expect("the fixture parses");
        assert_eq!(webm.duration(), Some(1.0));
    }

    #[test]
    fn should_stop_the_walk_at_the_first_cluster() {
        // The trailing lone 0x00 byte rides the fixture (the width-9 ID
        // — Malformed if walked); the parse succeeds because the walk
        // stops at the first Cluster (the real file's Cues-after-Cluster
        // shape rides the same rule).
        let webm = WebmDemux::parse(&fixture_webm()).expect("the walk stops at the Cluster");
        assert_eq!(webm.duration(), Some(1.0));
    }

    // --- the fail-closed vectors ---

    #[test]
    fn should_fail_closed_on_an_empty_resource() {
        let err = WebmDemux::parse(b"").expect_err("empty fails closed");
        assert!(matches!(err, super::WebmError::Empty));
    }

    #[test]
    fn should_fail_closed_on_a_missing_header() {
        let err = WebmDemux::parse(b"not ebml at all").expect_err("a bad start fails closed");
        assert!(matches!(err, super::WebmError::MissingHeader));
    }

    #[test]
    fn should_fail_closed_on_an_invalid_doc_type() {
        // The absent DocType fails closed...
        let header = uint_el(0x4286, 1); // no DocType
        let ebml = el(0x1A45DFA3, &header);
        let segment = el(0x18538067, &info_one_second());
        let err = WebmDemux::parse(&[ebml, segment.clone()].concat())
            .expect_err("the absent DocType fails closed");
        assert!(matches!(err, super::WebmError::InvalidDocType));

        // ...and an unknown DocType does too.
        let mut header = uint_el(0x4286, 1);
        header.extend_from_slice(&string_el(0x4282, "mkv"));
        let ebml = el(0x1A45DFA3, &header);
        let err = WebmDemux::parse(&[ebml, segment].concat())
            .expect_err("the unknown DocType fails closed");
        assert!(matches!(err, super::WebmError::InvalidDocType));
    }

    #[test]
    fn should_fail_closed_on_a_missing_segment() {
        let mut header = uint_el(0x4286, 1);
        header.extend_from_slice(&string_el(0x4282, "webm"));
        let ebml = el(0x1A45DFA3, &header);
        let err = WebmDemux::parse(&ebml).expect_err("the header-only resource fails closed");
        assert!(matches!(err, super::WebmError::MissingSegment));
    }

    #[test]
    fn should_fail_closed_on_a_truncated_element() {
        // The Segment's declared size rides past the input.
        let mut header = uint_el(0x4286, 1);
        header.extend_from_slice(&string_el(0x4282, "webm"));
        let ebml = el(0x1A45DFA3, &header);
        let mut segment = id_bytes(0x18538067);
        segment.extend_from_slice(&size_bytes(1000)); // a size the input cannot carry
        segment.extend_from_slice(&info_one_second());
        let err = WebmDemux::parse(&[ebml, segment].concat())
            .expect_err("the truncated size fails closed");
        assert!(matches!(err, super::WebmError::Truncated));
    }

    #[test]
    fn should_fail_closed_on_a_zero_timestamp_scale() {
        let mut body = uint_el(0x2AD7B1, 0);
        body.extend_from_slice(&f64_el(0x4489, 1000.0));
        let info = el(0x1549A966, &body);
        let err = WebmDemux::parse(&webm_with_segment_children(&info))
            .expect_err("the zero scale fails closed");
        assert!(matches!(err, super::WebmError::InvalidScale));
    }

    #[test]
    fn should_fail_closed_on_a_negative_duration() {
        let mut body = uint_el(0x2AD7B1, TS_SCALE);
        body.extend_from_slice(&f64_el(0x4489, -5.0));
        let info = el(0x1549A966, &body);
        let err = WebmDemux::parse(&webm_with_segment_children(&info))
            .expect_err("the negative duration fails closed");
        assert!(matches!(err, super::WebmError::InvalidDuration));
    }

    #[test]
    fn should_fail_closed_on_an_unsupported_float_width() {
        // The Duration rides a 12-byte body (the float128 shape — the
        // v0 float gate rides the 4/8-byte widths only).
        let mut body = uint_el(0x2AD7B1, TS_SCALE);
        body.extend_from_slice(&el(0x4489, &[0u8; 12]));
        let info = el(0x1549A966, &body);
        let err = WebmDemux::parse(&webm_with_segment_children(&info))
            .expect_err("the 12-byte float fails closed");
        assert!(matches!(err, super::WebmError::Malformed));
    }

    #[test]
    fn should_fail_closed_on_an_oversized_uint() {
        // The Channels value rides 9 bytes inside the Audio master (the
        // uint gate caps at the 8-byte width — the field the reader
        // actually reads; the TrackEntry-level skip path rides no gate).
        let mut oversized = id_bytes(0x9F);
        oversized.extend_from_slice(&size_bytes(9));
        oversized.extend_from_slice(&[0u8; 9]);
        let audio = el(0xE1, &oversized);
        let mut entry = uint_el(0xD7, 1);
        entry.extend_from_slice(&string_el(0x86, "A_OPUS"));
        entry.extend_from_slice(&uint_el(0x83, 2));
        entry.extend_from_slice(&audio);
        let tracks = el(0x1654AE6B, &el(0xAE, &entry));
        let children = [&info_one_second()[..], &tracks[..]].concat();
        let err = WebmDemux::parse(&webm_with_segment_children(&children))
            .expect_err("the 9-byte uint fails closed");
        assert!(matches!(err, super::WebmError::Malformed));
    }
}
