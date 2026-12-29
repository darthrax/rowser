//! Headless screenshot output: a minimal, deterministic PNG encoder that
//! turns a [`Framebuffer`] into PNG bytes (docs/decisions.md D24).
//!
//! The encoder writes the smallest PNG that satisfies the Phase 1 exit gate
//! (docs/from-scratch-plan.md §4): 8-bit RGBA, non-interlaced, one `IDAT`
//! chunk of filter-0 scanlines zlib-compressed with flate2. It is the output
//! seam for the CPU rasterizer (D4/D23); the wgpu backend must produce pixels
//! that encode identically.

use crate::raster::Framebuffer;

/// The eight bytes every PNG file must start with.
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Errors returned by [`encode_png`].
#[derive(Debug)]
pub enum PngError {
    /// The zlib stream writer failed. Writing to an in-memory buffer cannot
    /// fail in practice; this exists so the failure path is explicit and
    /// never silently ignored.
    Compression(std::io::Error),
}

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Compression(err) => write!(f, "PNG compression failed: {err}"),
        }
    }
}

impl std::error::Error for PngError {}

/// Encodes `fb` as a minimal PNG file (PNG signature, `IHDR`, one `IDAT`,
/// `IEND`).
///
/// The output is deterministic: identical framebuffers always produce
/// identical bytes (fixed compression level, pinned flate2 version).
///
/// # Errors
///
/// Returns [`PngError::Compression`] if the in-memory zlib writer fails,
/// which cannot happen for a `Vec<u8>` target in practice.
pub fn encode_png(fb: &Framebuffer) -> Result<Vec<u8>, PngError> {
    use std::io::Write as _;

    let mut out = Vec::new();
    out.extend_from_slice(&SIGNATURE);

    // IHDR: width, height, bit depth 8, color type 6 (RGBA), compression 0
    // (deflate), filter method 0, interlace 0.
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&fb.width().to_be_bytes());
    ihdr.extend_from_slice(&fb.height().to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut out, b"IHDR", &ihdr);

    // IDAT: one zlib stream of filter-0 (None) scanlines over the RGBA8 row
    //-major pixels. The fixed default compression level keeps the output
    // deterministic for identical pixels (D24).
    let width = fb.width();
    let stride = (width as usize)
        .checked_mul(4)
        .expect("framebuffer row exceeds the platform address space");
    let raw = fb.as_raw();
    let mut scanlines = Vec::with_capacity(raw.len() + fb.height() as usize);
    for row in raw.chunks(stride) {
        scanlines.push(0u8);
        scanlines.extend_from_slice(row);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&scanlines)
        .map_err(PngError::Compression)?;
    let idat = encoder.finish().map_err(PngError::Compression)?;
    write_chunk(&mut out, b"IDAT", &idat);

    // IEND: empty payload.
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Appends one PNG chunk: big-endian length, type, data, then the CRC-32
/// (IEEE) of `kind || data` per the PNG specification.
fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(kind);
    hasher.update(data);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::{Color, PaintOp, Rect};

    /// Builds a framebuffer filled by the given ops at `width` x `height`.
    fn rendered(width: u32, height: u32, ops: &[PaintOp]) -> Framebuffer {
        let mut fb = Framebuffer::new(width, height);
        crate::raster::rasterize(ops, &mut fb);
        fb
    }

    /// Splits a PNG byte stream into `(kind, data)` chunks, asserting the
    /// signature and that no trailing bytes remain. CRC placement is checked
    /// by [`chunk_crc_ok`].
    fn chunks(png: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert_eq!(&png[..8], &SIGNATURE, "missing PNG signature");
        let mut out = Vec::new();
        let mut i = 8;
        while i + 8 <= png.len() {
            let len = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = png[i + 4..i + 8].try_into().unwrap();
            assert!(
                i + 12 + len <= png.len(),
                "chunk {kind:?} truncated at offset {i}"
            );
            out.push((kind, png[i + 8..i + 8 + len].to_vec()));
            i += 12 + len;
        }
        assert_eq!(i, png.len(), "trailing bytes after last chunk");
        out
    }

    /// Whether a chunk's trailing CRC-32 matches `crc32fast` over
    /// `kind || data` (the PNG spec's chunk checksum rule).
    fn chunk_crc_ok(png: &[u8], kind: &[u8; 4]) -> bool {
        let mut i = 8;
        while i + 8 <= png.len() {
            let len = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
            let chunk_kind: [u8; 4] = png[i + 4..i + 8].try_into().unwrap();
            if &chunk_kind == kind {
                let stored = u32::from_be_bytes(png[i + 8 + len..i + 12 + len].try_into().unwrap());
                return stored == crc32fast::hash(&png[i + 4..i + 8 + len]);
            }
            i += 12 + len;
        }
        false
    }

    #[test]
    fn should_start_with_png_signature() {
        let fb = rendered(1, 1, &[]);
        let png = encode_png(&fb).unwrap();
        assert_eq!(&png[..8], &SIGNATURE);
    }

    #[test]
    fn should_emit_ihdr_idat_iend_chunks_in_order_with_valid_checksums() {
        let fb = rendered(2, 2, &[]);
        let png = encode_png(&fb).unwrap();
        let kinds: Vec<[u8; 4]> = chunks(&png).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, vec![*b"IHDR", *b"IDAT", *b"IEND"]);
        for kind in [*b"IHDR", *b"IDAT", *b"IEND"] {
            assert!(chunk_crc_ok(&png, &kind), "bad CRC in {kind:?} chunk");
        }
    }

    #[test]
    fn should_write_ihdr_with_dimensions_and_rgba_color_type() {
        // Golden IHDR for a 2x3 image, computed per the PNG spec:
        // length 13, "IHDR", width=2, height=3, bit depth 8, color type 6
        // (RGBA), compression 0, filter 0, interlace 0, then CRC-32.
        let golden: [u8; 25] = [
            0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00,
            0x00, 0x03, 0x08, 0x06, 0x00, 0x00, 0x00, 0xB9, 0xEA, 0xDE, 0x81,
        ];
        let fb = rendered(2, 3, &[]);
        let png = encode_png(&fb).unwrap();
        assert!(
            png.windows(golden.len()).any(|window| window == golden),
            "golden IHDR chunk not found"
        );
    }

    #[test]
    fn should_end_with_iend_chunk() {
        // Golden IEND chunk: length 0, "IEND", CRC-32 0xAE426082.
        let golden: [u8; 12] = [
            0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let fb = rendered(1, 1, &[]);
        let png = encode_png(&fb).unwrap();
        assert!(png.ends_with(&golden), "PNG does not end with golden IEND");
    }

    #[test]
    fn should_inflate_idat_to_filter_zero_rgba_scanlines() {
        let ops = [
            PaintOp::Clear {
                color: Color::WHITE,
            },
            PaintOp::FillRect {
                rect: Rect::new(0, 0, 1, 1),
                color: Color::new(255, 0, 0, 255),
            },
        ];
        let fb = rendered(2, 2, &ops);
        let png = encode_png(&fb).unwrap();
        let idat = chunks(&png)
            .into_iter()
            .find(|(kind, _)| *kind == *b"IDAT")
            .map(|(_, data)| data)
            .expect("IDAT chunk missing");
        use std::io::Read as _;
        let mut plain = Vec::new();
        flate2::read::ZlibDecoder::new(&idat[..])
            .read_to_end(&mut plain)
            .unwrap();
        // Two rows, each: filter byte 0 followed by 2 RGBA pixels.
        let mut expected = Vec::new();
        expected.push(0u8);
        expected.extend_from_slice(&[255, 0, 0, 255, 255, 255, 255, 255]);
        expected.push(0u8);
        expected.extend_from_slice(&[255, 255, 255, 255, 255, 255, 255, 255]);
        assert_eq!(plain, expected);
    }

    #[test]
    fn should_be_deterministic_for_identical_input() {
        let ops = [PaintOp::FillRect {
            rect: Rect::new(0, 0, 4, 4),
            color: Color::new(10, 20, 30, 128),
        }];
        let fb = rendered(4, 4, &ops);
        assert_eq!(encode_png(&fb).unwrap(), encode_png(&fb).unwrap());
    }

    #[test]
    fn should_differ_for_different_pixels() {
        let a = rendered(2, 2, &[]);
        let b = rendered(
            2,
            2,
            &[PaintOp::FillRect {
                rect: Rect::new(0, 0, 2, 2),
                color: Color::BLACK,
            }],
        );
        assert_ne!(encode_png(&a).unwrap(), encode_png(&b).unwrap());
    }
}
