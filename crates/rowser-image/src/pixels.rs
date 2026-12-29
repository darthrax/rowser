//! RGBA8 pixel buffer with nearest-neighbor resize (our pixel model, D23).

use crate::error::ImageError;

/// Hard cap on the total pixels of any [`Image`] this crate produces (decode or
/// resize): 16 Mi pixels (4096×4096), bounding RGBA8 storage to 64 MiB. The
/// decompression-bomb guard required by the AGENTS security rules — a small
/// encoded input must never expand into an unbounded allocation.
pub const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// A decoded image: straight-alpha RGBA8, row-major, matching the D23
/// framebuffer pixel model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Image {
    /// Build from raw RGBA8 bytes. Validates non-zero dimensions and that the
    /// buffer length is exactly `width * height * 4`.
    pub fn from_raw(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::ZeroDimension);
        }
        let expected = match (width as u64)
            .checked_mul(height as u64)
            .and_then(|pixels| pixels.checked_mul(4))
        {
            Some(bytes) if bytes <= usize::MAX as u64 => bytes as usize,
            _ => {
                return Err(ImageError::TooLarge {
                    width,
                    height,
                    max_pixels: u64::MAX,
                });
            }
        };
        if rgba.len() != expected {
            return Err(ImageError::BufferLengthMismatch {
                expected,
                actual: rgba.len(),
            });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The RGBA8 bytes, row-major (`(y * width + x) * 4`).
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// The pixel at `(x, y)` as `[r, g, b, a]`, or `None` when out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some([
            self.rgba[index],
            self.rgba[index + 1],
            self.rgba[index + 2],
            self.rgba[index + 3],
        ])
    }

    /// Rescale to `width`×`height` with nearest-neighbor sampling (v1
    /// semantics; smoothing is later polish). Mapping: source coordinate
    /// `floor(dst * src / dst_size)`. Same dimensions return an identical
    /// image; zero dimensions and over-cap outputs are errors.
    pub fn resize(&self, width: u32, height: u32) -> Result<Image, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::ZeroDimension);
        }
        if width == self.width && height == self.height {
            return Ok(self.clone());
        }
        if (width as u64) * (height as u64) > MAX_IMAGE_PIXELS {
            return Err(ImageError::TooLarge {
                width,
                height,
                max_pixels: MAX_IMAGE_PIXELS,
            });
        }
        let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            let source_y = (y as u64 * u64::from(self.height)) / u64::from(height);
            for x in 0..width {
                let source_x = (x as u64 * u64::from(self.width)) / u64::from(width);
                let source = (source_y * u64::from(self.width) + source_x) as usize * 4;
                let target = ((y as usize) * (width as usize) + (x as usize)) * 4;
                out[target..target + 4].copy_from_slice(&self.rgba[source..source + 4]);
            }
        }
        Ok(Image {
            width,
            height,
            rgba: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2×2: red, green / blue, white.
    fn image_2x2() -> Image {
        Image::from_raw(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .expect("valid 2x2 image")
    }

    #[test]
    fn should_accept_valid_raw_buffer() {
        let img = image_2x2();
        assert_eq!((img.width(), img.height()), (2, 2));
        assert_eq!(img.rgba().len(), 16);
    }

    #[test]
    fn should_reject_zero_dimensions() {
        assert_eq!(
            Image::from_raw(0, 2, vec![0u8; 8]),
            Err(ImageError::ZeroDimension)
        );
        assert_eq!(
            Image::from_raw(2, 0, vec![0u8; 8]),
            Err(ImageError::ZeroDimension)
        );
    }

    #[test]
    fn should_reject_buffer_length_mismatch() {
        assert_eq!(
            Image::from_raw(2, 2, vec![0u8; 15]),
            Err(ImageError::BufferLengthMismatch {
                expected: 16,
                actual: 15
            })
        );
    }

    #[test]
    fn should_read_pixel_and_return_none_out_of_bounds() {
        let img = image_2x2();
        assert_eq!(img.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(img.pixel(1, 0), Some([0, 255, 0, 255]));
        assert_eq!(img.pixel(0, 1), Some([0, 0, 255, 255]));
        assert_eq!(img.pixel(1, 1), Some([255, 255, 255, 255]));
        assert_eq!(img.pixel(2, 0), None);
        assert_eq!(img.pixel(0, 2), None);
    }

    #[test]
    fn should_return_identical_image_when_resized_to_same_dimensions() {
        let img = image_2x2();
        assert_eq!(img.resize(2, 2).expect("identity resize"), img);
    }

    #[test]
    fn should_resize_up_with_nearest_neighbor_mapping() {
        let up = image_2x2().resize(4, 4).expect("upscale");
        assert_eq!((up.width(), up.height()), (4, 4));
        // floor(dst * 2 / 4): dst x/y 0,1 -> src 0; dst 2,3 -> src 1.
        assert_eq!(up.pixel(0, 0), Some([255, 0, 0, 255])); // src (0,0) red
        assert_eq!(up.pixel(1, 0), Some([255, 0, 0, 255])); // src (0,0) red
        assert_eq!(up.pixel(0, 2), Some([0, 0, 255, 255])); // src (0,1) blue
        assert_eq!(up.pixel(2, 2), Some([255, 255, 255, 255])); // src (1,1) white
        assert_eq!(up.pixel(3, 3), Some([255, 255, 255, 255])); // src (1,1) white
    }

    #[test]
    fn should_resize_down_with_nearest_neighbor_mapping() {
        // 4×1 row (red, green, blue, white) -> 2×1 keeps floor-mapped columns.
        let row = Image::from_raw(
            4,
            1,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .expect("valid 4x1");
        let down = row.resize(2, 1).expect("downscale");
        assert_eq!((down.width(), down.height()), (2, 1));
        // floor(0 * 4 / 2) = 0 -> red; floor(1 * 4 / 2) = 2 -> blue.
        assert_eq!(down.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(down.pixel(1, 0), Some([0, 0, 255, 255]));
    }

    #[test]
    fn should_reject_zero_dimension_resize() {
        assert_eq!(image_2x2().resize(0, 2), Err(ImageError::ZeroDimension));
        assert_eq!(image_2x2().resize(2, 0), Err(ImageError::ZeroDimension));
    }

    #[test]
    fn should_reject_resize_beyond_pixel_cap() {
        // 5000×5000 = 25M pixels > 16M cap; must fail before allocating.
        assert_eq!(
            image_2x2().resize(5000, 5000),
            Err(ImageError::TooLarge {
                width: 5000,
                height: 5000,
                max_pixels: MAX_IMAGE_PIXELS
            })
        );
    }
}
