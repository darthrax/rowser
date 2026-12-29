//! Paint display list: the ordered, engine-neutral description of what to draw.
//!
//! The display list is pure data (Tier C semantics live in [`PaintOp`] and
//! [`DisplayList`]); turning it into pixels is the job of the CPU rasterizer
//! ([`crate::raster`]) or, later, the wgpu backend (docs/decisions.md D4).

use crate::raster::Framebuffer;

/// An 8-bit-per-channel RGBA color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel (0 = fully transparent, 255 = opaque).
    pub a: u8,
}

impl Color {
    /// Constructs a color from its four 8-bit channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Fully transparent black.
    pub const TRANSPARENT: Color = Color::new(0, 0, 0, 0);
    /// Fully opaque white.
    pub const WHITE: Color = Color::new(255, 255, 255, 255);
    /// Fully opaque black.
    pub const BLACK: Color = Color::new(0, 0, 0, 255);

    /// Source-over blend of this color (the source) over `dst` (the destination).
    ///
    /// Uses straight (non-premultiplied) alpha with 8-bit precision and
    /// truncating division:
    /// `out_a = a_s + a_d * (255 - a_s) / 255`, and each channel
    /// `c = (c_s * a_s + c_d * a_d * (255 - a_s) / 255) / out_a`.
    #[must_use]
    pub fn blend_over(self, dst: Color) -> Color {
        let a_s = u32::from(self.a);
        let a_d = u32::from(dst.a);
        let inv = 255 - a_s;
        let out_a = a_s + a_d * inv / 255;
        if out_a == 0 {
            return Color::TRANSPARENT;
        }
        let mix = |c_s: u8, c_d: u8| -> u8 {
            let acc = u32::from(c_s) * a_s + u32::from(c_d) * a_d * inv / 255;
            let c = acc / out_a;
            u8::try_from(c).unwrap_or(u8::MAX)
        };
        Color::new(
            mix(self.r, dst.r),
            mix(self.g, dst.g),
            mix(self.b, dst.b),
            u8::try_from(out_a).unwrap_or(u8::MAX),
        )
    }
}

/// An axis-aligned rectangle in pixel space.
///
/// `x`/`y` are the top-left corner and may be negative (a rect may extend
/// off-canvas; rasterizers clip it). `width`/`height` are non-negative; a rect
/// with either dimension zero is empty and paints nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// X coordinate of the left edge (may be negative).
    pub x: i32,
    /// Y coordinate of the top edge (may be negative).
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Rect {
    /// Constructs a rect from its top-left corner and size.
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the rect covers no pixels.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// One paint operation in a [`DisplayList`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintOp {
    /// Replace every pixel of the target with `color`.
    Clear {
        /// The solid color to fill with.
        color: Color,
    },
    /// Fill `rect` with `color`, blended source-over what is already there.
    FillRect {
        /// The rectangle to fill (clipped to the canvas by the rasterizer).
        rect: Rect,
        /// The color to fill with.
        color: Color,
    },
}

/// An ordered list of [`PaintOp`]s describing a frame.
///
/// Ops are painted in order: later ops draw over earlier ones. The list is
/// pure data so it can be recorded by any front end and replayed by any
/// backend (CPU rasterizer today, wgpu later).
#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    ops: Vec<PaintOp>,
}

impl DisplayList {
    /// Creates an empty display list.
    #[must_use]
    pub fn new() -> Self {
        Self { ops: Vec::new() }
    }

    /// Appends an op to the end of the list (painted last).
    pub fn push(&mut self, op: PaintOp) {
        self.ops.push(op);
    }

    /// Number of ops in the list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the list contains no ops.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The ops in paint order.
    #[must_use]
    pub fn ops(&self) -> &[PaintOp] {
        &self.ops
    }

    /// Replays the list into `fb`, in order.
    pub fn rasterize(&self, fb: &mut Framebuffer) {
        crate::raster::rasterize(&self.ops, fb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_blend_semi_transparent_source_over_opaque_white() {
        // src (0,0,255,128) over opaque white (255,255,255,255):
        // out_a = 128 + 255*(255-128)/255 = 255
        // out_r = (0*128 + 255*127) / 255 = 127  (same for g)
        let src = Color::new(0, 0, 255, 128);
        let dst = Color::WHITE;
        assert_eq!(src.blend_over(dst), Color::new(127, 127, 255, 255));
    }

    #[test]
    fn should_blend_fully_opaque_source_completely() {
        let src = Color::BLACK;
        assert_eq!(src.blend_over(Color::WHITE), Color::BLACK);
    }

    #[test]
    fn should_leave_destination_unchanged_when_source_transparent() {
        assert_eq!(Color::TRANSPARENT.blend_over(Color::WHITE), Color::WHITE);
    }

    #[test]
    fn should_blend_over_transparent_destination_as_plain_source() {
        let src = Color::new(10, 20, 30, 128);
        assert_eq!(src.blend_over(Color::TRANSPARENT), src);
    }

    #[test]
    fn should_treat_zero_sized_rect_as_empty() {
        assert!(Rect::new(0, 0, 0, 5).is_empty());
        assert!(Rect::new(0, 0, 5, 0).is_empty());
        assert!(!Rect::new(0, 0, 5, 5).is_empty());
    }

    #[test]
    fn should_push_ops_in_order_and_expose_them() {
        let mut list = DisplayList::new();
        assert!(list.is_empty());
        list.push(PaintOp::Clear {
            color: Color::WHITE,
        });
        list.push(PaintOp::FillRect {
            rect: Rect::new(0, 0, 2, 2),
            color: Color::BLACK,
        });
        assert_eq!(list.len(), 2);
        assert!(!list.is_empty());
        assert_eq!(
            list.ops()[0],
            PaintOp::Clear {
                color: Color::WHITE
            }
        );
        assert_eq!(
            list.ops()[1],
            PaintOp::FillRect {
                rect: Rect::new(0, 0, 2, 2),
                color: Color::BLACK
            }
        );
    }
}
