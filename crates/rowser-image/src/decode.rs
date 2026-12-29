//! Format sniffing and decode to RGBA8 with the pixel-cap bomb guard (D7).

use std::io::Cursor;

use crate::error::ImageError;
use crate::pixels::{Image, MAX_IMAGE_PIXELS};

/// Decode encoded image bytes into an [`Image`].
///
/// The format is sniffed from the content (not any filename hint); PNG, JPEG,
/// GIF, and WebP are supported (D7). Animated formats decode their first
/// frame. Dimensions are read before the pixel data is decoded and rejected
/// when zero or above [`MAX_IMAGE_PIXELS`] (decompression-bomb guard), so a
/// small hostile input cannot expand into a huge allocation.
pub fn decode(bytes: &[u8]) -> Result<Image, ImageError> {
    let format = image::guess_format(bytes).map_err(|_| ImageError::UnknownFormat)?;

    // Read dimensions from the header before decoding pixels: the bomb guard
    // must reject huge allocations without the decoder ever allocating them.
    let (width, height) = read_dimensions(bytes, format)?;
    if width == 0 || height == 0 {
        return Err(ImageError::ZeroDimension);
    }
    if (width as u64) * (height as u64) > MAX_IMAGE_PIXELS {
        return Err(ImageError::TooLarge {
            width,
            height,
            max_pixels: MAX_IMAGE_PIXELS,
        });
    }

    let mut reader = image::ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    let dynamic = reader.decode().map_err(|e| ImageError::CorruptData {
        format: format_name(format),
        detail: e.to_string(),
    })?;
    let rgba = dynamic.to_rgba8();
    Image::from_raw(rgba.width(), rgba.height(), rgba.into_raw())
}

/// Header-only dimension read via a freshly constructed decoder (cheap for all
/// four formats: PNG IHDR, JPEG SOF scan, GIF descriptor, WebP header).
fn read_dimensions(bytes: &[u8], format: image::ImageFormat) -> Result<(u32, u32), ImageError> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader
        .into_dimensions()
        .map_err(|e| ImageError::CorruptData {
            format: format_name(format),
            detail: e.to_string(),
        })
}

/// Stable, human-readable name for an [`image::ImageFormat`] in error messages.
fn format_name(format: image::ImageFormat) -> String {
    format!("{format:?}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba};
    use std::io::Cursor;

    /// Encode a solid-color RGBA image with the `image` crate (in-memory, no IO).
    fn encode_rgba(format: ImageFormat, width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(image::ImageBuffer::from_fn(width, height, |_, _| {
            Rgba(color)
        }));
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), format)
            .expect("encode test image");
        buf
    }

    /// Build a PNG header (signature + IHDR + a minimal complete IDAT chunk)
    /// claiming the given dimensions, with correct chunk CRCs. The image
    /// crate's decoder reads metadata up to the first IDAT, so the bomb fixture
    /// must carry an IDAT chunk header for `into_dimensions` to succeed; the
    /// guard must then fire on dimensions before any pixel data is decoded.
    fn png_header_with_dimensions(width: u32, height: u32) -> Vec<u8> {
        fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(kind);
            body.extend_from_slice(data);
            let crc = crc32fast::hash(&body);
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc.to_be_bytes());
            out
        }

        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // color type: RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace

        let mut out = Vec::new();
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        out.extend_from_slice(&chunk(b"IHDR", &ihdr));
        out.extend_from_slice(&chunk(b"IDAT", &[0, 0, 0, 0]));
        out
    }

    #[test]
    fn should_decode_png_round_trip() {
        let bytes = encode_rgba(ImageFormat::Png, 2, 2, [255, 0, 0, 255]);
        let img = decode(&bytes).expect("png decode");
        assert_eq!((img.width(), img.height()), (2, 2));
        assert_eq!(img.pixel(1, 1), Some([255, 0, 0, 255]));
    }

    #[test]
    fn should_decode_gif_round_trip() {
        // GIF is a lossless palette format: solid color survives exactly.
        let bytes = encode_rgba(ImageFormat::Gif, 3, 2, [0, 128, 255, 255]);
        let img = decode(&bytes).expect("gif decode");
        assert_eq!((img.width(), img.height()), (3, 2));
        assert_eq!(img.pixel(0, 0), Some([0, 128, 255, 255]));
    }

    #[test]
    fn should_decode_webp_round_trip() {
        // The image crate encodes WebP losslessly, so pixels survive exactly.
        let bytes = encode_rgba(ImageFormat::WebP, 4, 4, [10, 20, 30, 255]);
        let img = decode(&bytes).expect("webp decode");
        assert_eq!((img.width(), img.height()), (4, 4));
        assert_eq!(img.pixel(3, 0), Some([10, 20, 30, 255]));
    }

    #[test]
    fn should_decode_jpeg_within_codec_tolerance() {
        // JPEG is lossy and has no alpha: encode RGB, allow small codec error.
        let img_rgb = DynamicImage::ImageRgb8(image::ImageBuffer::from_fn(4, 4, |_, _| {
            image::Rgb([200, 100, 50])
        }));
        let mut buf = Vec::new();
        img_rgb
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
            .expect("jpeg encode");
        let img = decode(&buf).expect("jpeg decode");
        assert_eq!((img.width(), img.height()), (4, 4));
        let [r, g, b, a] = img.pixel(0, 0).expect("in bounds");
        assert!((r as i32 - 200).abs() <= 8, "r={r}");
        assert!((g as i32 - 100).abs() <= 8, "g={g}");
        assert!((b as i32 - 50).abs() <= 8, "b={b}");
        assert_eq!(a, 255);
    }

    #[test]
    fn should_reject_unknown_format() {
        assert_eq!(
            decode(b"this is definitely not an image"),
            Err(ImageError::UnknownFormat)
        );
        assert_eq!(decode(&[]), Err(ImageError::UnknownFormat));
    }

    #[test]
    fn should_reject_truncated_png_as_corrupt() {
        let bytes = encode_rgba(ImageFormat::Png, 2, 2, [1, 2, 3, 255]);
        // Keep signature + IHDR (first 33 bytes) plus a partial scanline block.
        let truncated = &bytes[..36];
        assert!(matches!(
            decode(truncated),
            Err(ImageError::CorruptData { .. })
        ));
    }

    #[test]
    fn should_reject_dimension_bomb_before_decoding() {
        // PNG claiming 100_000×100_000 (10^10 pixels) with a minimal IDAT chunk
        // so decoder metadata parsing succeeds; the guard must fire on
        // dimensions, before any pixel data is decoded or allocated.
        let bytes = png_header_with_dimensions(100_000, 100_000);
        assert_eq!(
            decode(&bytes),
            Err(ImageError::TooLarge {
                width: 100_000,
                height: 100_000,
                max_pixels: MAX_IMAGE_PIXELS
            })
        );
    }
}
