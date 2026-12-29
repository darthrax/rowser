//! Error type for image decode, construction, and resize.

use std::fmt;

/// Failure mode for [`crate::decode`], [`crate::Image`] construction, and resize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// No registered decoder recognized the encoded bytes (format sniffing failed).
    UnknownFormat,
    /// The format was recognized but the data is corrupt, truncated, or undecodable.
    CorruptData {
        /// Format name as the decoder sees it (e.g. `"Png"`).
        format: String,
        /// Decoder detail message.
        detail: String,
    },
    /// Decoded (or resized) dimensions exceed the hard pixel cap — the
    /// decompression-bomb guard (a small input must not expand into a huge
    /// allocation).
    TooLarge {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
        /// Cap that was exceeded.
        max_pixels: u64,
    },
    /// A zero width or height was requested or produced; images are non-empty.
    ZeroDimension,
    /// [`crate::Image::from_raw`] buffer length did not match `width * height * 4`.
    BufferLengthMismatch {
        /// Expected `width * height * 4`.
        expected: usize,
        /// Actual buffer length.
        actual: usize,
    },
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFormat => {
                write!(f, "no known image format matches the input bytes")
            }
            Self::CorruptData { format, detail } => {
                write!(f, "corrupt {format} image data: {detail}")
            }
            Self::TooLarge {
                width,
                height,
                max_pixels,
            } => write!(
                f,
                "image dimensions {width}x{height} exceed the {max_pixels}-pixel cap"
            ),
            Self::ZeroDimension => write!(f, "image dimensions must be non-zero"),
            Self::BufferLengthMismatch { expected, actual } => write!(
                f,
                "pixel buffer length {actual} does not match width*height*4 = {expected}"
            ),
        }
    }
}

impl std::error::Error for ImageError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_display_meaningful_message_per_variant() {
        assert!(
            ImageError::UnknownFormat
                .to_string()
                .contains("no known image format")
        );
        let corrupt = ImageError::CorruptData {
            format: "Png".to_string(),
            detail: "truncated".to_string(),
        };
        assert!(corrupt.to_string().contains("Png") && corrupt.to_string().contains("truncated"));
        let too_large = ImageError::TooLarge {
            width: 10,
            height: 20,
            max_pixels: 100,
        };
        assert!(too_large.to_string().contains("10x20") && too_large.to_string().contains("100"));
        assert!(ImageError::ZeroDimension.to_string().contains("non-zero"));
        let mismatch = ImageError::BufferLengthMismatch {
            expected: 16,
            actual: 15,
        };
        assert!(mismatch.to_string().contains("15") && mismatch.to_string().contains("16"));
    }

    #[test]
    fn should_be_a_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<ImageError>();
    }
}
