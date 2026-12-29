//! CPU rasterizer: turns a [`crate::paint::DisplayList`] into an RGBA8 pixel
//! buffer with no GPU dependency (docs/decisions.md D4). This is the
//! deterministic rendering path used for headless/CI work and as the fallback
//! backend; the wgpu backend must produce identical pixels.

use crate::paint::{Color, GlyphBitmap, PaintOp, Rect};

/// A row-major RGBA8 pixel buffer with a top-left origin.
///
/// Pixel `(0, 0)` is the top-left corner; x grows right, y grows down.
/// Coordinates outside the buffer are clipped away, never panic.
#[derive(Clone, Debug)]
pub struct Framebuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Framebuffer {
    /// Creates a `width` x `height` buffer filled with [`Color::TRANSPARENT`].
    ///
    /// # Panics
    /// Panics if `width * height * 4` overflows `usize` or the allocation
    /// fails.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        let bytes = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|px| px.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .expect("framebuffer dimensions exceed the platform address space");
        Self {
            width,
            height,
            pixels: vec![0; bytes],
        }
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The color at `(x, y)`, or `None` if the coordinate is off-canvas.
    #[must_use]
    pub fn pixel(&self, x: i32, y: i32) -> Option<Color> {
        if x < 0 || y < 0 {
            return None;
        }
        let (ux, uy) = (x as u32, y as u32);
        if ux >= self.width || uy >= self.height {
            return None;
        }
        Some(self.read_pixel(ux, uy))
    }

    /// Replaces every pixel with `color`.
    pub fn clear(&mut self, color: Color) {
        let rgba = [color.r, color.g, color.b, color.a];
        let (chunks, _) = self.pixels.as_chunks_mut::<4>();
        for px in chunks {
            px.copy_from_slice(&rgba);
        }
    }

    /// Fills `rect` with `color`, blended source-over the current contents.
    ///
    /// Pixels outside the buffer are clipped; an empty rect is a no-op.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        if rect.is_empty() {
            return;
        }
        // Clip in i64 so extreme coordinates cannot overflow i32 arithmetic.
        let x0 = rect.x.max(0) as u32;
        let y0 = rect.y.max(0) as u32;
        let x1 = (i64::from(rect.x) + i64::from(rect.width))
            .min(i64::from(self.width))
            .max(0) as u32;
        let y1 = (i64::from(rect.y) + i64::from(rect.height))
            .min(i64::from(self.height))
            .max(0) as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                // In-bounds by construction: the buffer allocation succeeded,
                // so this index cannot exceed the pixel count.
                let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
                debug_assert!(idx + 4 <= self.pixels.len());
                let dst = Color::new(
                    self.pixels[idx],
                    self.pixels[idx + 1],
                    self.pixels[idx + 2],
                    self.pixels[idx + 3],
                );
                let out = color.blend_over(dst);
                self.pixels[idx] = out.r;
                self.pixels[idx + 1] = out.g;
                self.pixels[idx + 2] = out.b;
                self.pixels[idx + 3] = out.a;
            }
        }
    }

    /// Blits a glyph coverage bitmap with its top-left at `(x, y)`.
    ///
    /// Each bitmap pixel's source color is `color`'s RGB with the coverage
    /// byte as straight alpha (D23), blended source-over the current
    /// contents; `color`'s alpha channel is ignored (D30). Pixels outside
    /// the buffer are clipped; zero-coverage pixels paint nothing (they are
    /// the identity under source-over); an empty bitmap is a no-op.
    pub fn draw_glyph(&mut self, bitmap: &GlyphBitmap, x: i32, y: i32, color: Color) {
        let width = bitmap.width();
        let height = bitmap.height();
        if width == 0 || height == 0 {
            return;
        }
        // Clip in i64 so extreme coordinates cannot overflow i32 arithmetic
        // (same pattern as `fill_rect`).
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (i64::from(x) + i64::from(width))
            .min(i64::from(self.width))
            .max(0) as u32;
        let y1 = (i64::from(y) + i64::from(height))
            .min(i64::from(self.height))
            .max(0) as u32;
        let coverage = bitmap.coverage();
        for sy in y0..y1 {
            // Bitmap row/column for this screen pixel: non-negative and in
            // range by the clip bounds above.
            let bitmap_row = (i64::from(sy) - i64::from(y)) as usize;
            let row_start = bitmap_row * (width as usize);
            for sx in x0..x1 {
                let bitmap_col = (i64::from(sx) - i64::from(x)) as usize;
                let cov = coverage[row_start + bitmap_col];
                if cov == 0 {
                    // Zero coverage is the identity under source-over: the
                    // destination is unchanged whether we skip or blend.
                    continue;
                }
                let src = Color::new(color.r, color.g, color.b, cov);
                let idx = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                debug_assert!(idx + 4 <= self.pixels.len());
                let dst = Color::new(
                    self.pixels[idx],
                    self.pixels[idx + 1],
                    self.pixels[idx + 2],
                    self.pixels[idx + 3],
                );
                let out = src.blend_over(dst);
                self.pixels[idx] = out.r;
                self.pixels[idx + 1] = out.g;
                self.pixels[idx + 2] = out.b;
                self.pixels[idx + 3] = out.a;
            }
        }
    }

    /// The raw RGBA8 pixels (row-major, `width * height * 4` bytes).
    #[must_use]
    pub fn as_raw(&self) -> &[u8] {
        &self.pixels
    }

    /// Reads the pixel at an already-validated in-bounds coordinate.
    fn read_pixel(&self, x: u32, y: u32) -> Color {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Color::new(
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        )
    }
}

/// Replays `ops` into `fb` in order.
///
/// `Clear` resets the buffer, `FillRect` blends source-over with clipping,
/// `DrawGlyph` blits a coverage bitmap with clipping.
pub fn rasterize(ops: &[PaintOp], fb: &mut Framebuffer) {
    for op in ops {
        match op {
            PaintOp::Clear { color } => fb.clear(*color),
            PaintOp::FillRect { rect, color } => fb.fill_rect(*rect, *color),
            PaintOp::DrawGlyph {
                bitmap,
                x,
                y,
                color,
            } => fb.draw_glyph(bitmap, *x, *y, *color),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::DisplayList;

    #[test]
    fn should_start_fully_transparent() {
        let fb = Framebuffer::new(4, 3);
        assert_eq!(fb.width(), 4);
        assert_eq!(fb.height(), 3);
        assert_eq!(fb.pixel(0, 0), Some(Color::TRANSPARENT));
        assert_eq!(fb.pixel(3, 2), Some(Color::TRANSPARENT));
        assert_eq!(fb.as_raw().len(), 4 * 3 * 4);
    }

    #[test]
    fn should_not_return_pixels_off_canvas() {
        let fb = Framebuffer::new(4, 3);
        assert_eq!(fb.pixel(-1, 0), None);
        assert_eq!(fb.pixel(0, -1), None);
        assert_eq!(fb.pixel(4, 0), None);
        assert_eq!(fb.pixel(0, 3), None);
    }

    #[test]
    fn should_fill_rect_with_opaque_color() {
        let mut fb = Framebuffer::new(4, 4);
        fb.fill_rect(Rect::new(1, 1, 2, 2), Color::new(255, 0, 0, 255));
        assert_eq!(fb.pixel(1, 1), Some(Color::new(255, 0, 0, 255)));
        assert_eq!(fb.pixel(2, 2), Some(Color::new(255, 0, 0, 255)));
        assert_eq!(fb.pixel(0, 0), Some(Color::TRANSPARENT));
        assert_eq!(fb.pixel(3, 3), Some(Color::TRANSPARENT));
    }

    #[test]
    fn should_clip_rect_partially_off_canvas() {
        let mut fb = Framebuffer::new(8, 8);
        // Rect straddling the top-left corner: only the (0,0)..(4,4) quarter
        // of it (5x5 pixels) is inside the canvas.
        fb.fill_rect(Rect::new(-5, -5, 10, 10), Color::BLACK);
        for y in 0..5 {
            for x in 0..5 {
                assert_eq!(fb.pixel(x, y), Some(Color::BLACK), "pixel ({x},{y})");
            }
        }
        assert_eq!(fb.pixel(5, 0), Some(Color::TRANSPARENT));
        assert_eq!(fb.pixel(0, 5), Some(Color::TRANSPARENT));
    }

    #[test]
    fn should_ignore_empty_rect() {
        let mut fb = Framebuffer::new(4, 4);
        fb.fill_rect(Rect::new(0, 0, 0, 4), Color::BLACK);
        fb.fill_rect(Rect::new(0, 0, 4, 0), Color::BLACK);
        assert_eq!(fb.pixel(0, 0), Some(Color::TRANSPARENT));
    }

    #[test]
    fn should_blend_semi_transparent_fill_over_existing_pixels() {
        let mut fb = Framebuffer::new(2, 2);
        fb.fill_rect(Rect::new(0, 0, 2, 2), Color::WHITE);
        fb.fill_rect(Rect::new(0, 0, 1, 1), Color::new(0, 0, 255, 128));
        assert_eq!(fb.pixel(0, 0), Some(Color::new(127, 127, 255, 255)));
        assert_eq!(fb.pixel(1, 0), Some(Color::WHITE));
    }

    #[test]
    fn should_clear_every_pixel() {
        let mut fb = Framebuffer::new(3, 3);
        fb.fill_rect(Rect::new(0, 0, 3, 3), Color::BLACK);
        fb.clear(Color::WHITE);
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
        assert_eq!(fb.pixel(2, 2), Some(Color::WHITE));
    }

    #[test]
    fn should_rasterize_display_list_in_paint_order() {
        let mut list = DisplayList::new();
        list.push(PaintOp::Clear {
            color: Color::WHITE,
        });
        list.push(PaintOp::FillRect {
            rect: Rect::new(1, 1, 3, 3),
            color: Color::new(255, 0, 0, 255),
        });
        list.push(PaintOp::FillRect {
            rect: Rect::new(2, 2, 1, 1),
            color: Color::new(0, 0, 255, 255),
        });
        let mut fb = Framebuffer::new(6, 6);
        list.rasterize(&mut fb);
        // Clear left the margin white; the later red rect covers (1,1)..(3,3);
        // the blue rect paints over red at its center.
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
        assert_eq!(fb.pixel(5, 5), Some(Color::WHITE));
        assert_eq!(fb.pixel(1, 1), Some(Color::new(255, 0, 0, 255)));
        assert_eq!(fb.pixel(3, 3), Some(Color::new(255, 0, 0, 255)));
        assert_eq!(fb.pixel(2, 2), Some(Color::new(0, 0, 255, 255)));
    }

    #[test]
    fn should_leave_buffer_untouched_for_empty_display_list() {
        let mut fb = Framebuffer::new(2, 2);
        fb.fill_rect(Rect::new(0, 0, 2, 2), Color::BLACK);
        DisplayList::new().rasterize(&mut fb);
        assert_eq!(fb.pixel(0, 0), Some(Color::BLACK));
    }

    #[test]
    fn should_clip_rect_fully_off_canvas_without_painting() {
        let mut fb = Framebuffer::new(4, 4);
        fb.fill_rect(Rect::new(10, 10, 4, 4), Color::BLACK);
        fb.fill_rect(Rect::new(-8, -8, 4, 4), Color::BLACK);
        assert_eq!(fb.pixel(0, 0), Some(Color::TRANSPARENT));
        assert_eq!(fb.pixel(3, 3), Some(Color::TRANSPARENT));
    }

    /// Helper: an all-`cov` 2x2 glyph bitmap.
    fn solid_bitmap(cov: u8) -> GlyphBitmap {
        GlyphBitmap::new(vec![cov; 4], 2, 2).expect("valid 2x2 bitmap")
    }

    const INK: Color = Color::new(90, 90, 90, 255);

    #[test]
    fn should_blit_full_coverage_glyph_as_opaque_ink() {
        let mut fb = Framebuffer::new(4, 4);
        fb.clear(Color::WHITE);
        fb.draw_glyph(&solid_bitmap(255), 1, 1, INK);
        for (x, y) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            assert_eq!(fb.pixel(x, y), Some(INK), "pixel ({x},{y})");
        }
        // Outside the bitmap: untouched.
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
        assert_eq!(fb.pixel(3, 3), Some(Color::WHITE));
    }

    #[test]
    fn should_blend_partial_coverage_as_straight_alpha() {
        // src (90,90,90) alpha 128 over opaque white, D23 truncating math:
        // out_a = 128 + 255*127/255 = 255; c = (90*128 + 255*255*127/255)/255
        // = 43905/255 = 172.
        let mut fb = Framebuffer::new(2, 2);
        fb.clear(Color::WHITE);
        fb.draw_glyph(&solid_bitmap(128), 0, 0, INK);
        assert_eq!(fb.pixel(0, 0), Some(Color::new(172, 172, 172, 255)));
        assert_eq!(fb.pixel(1, 0), Some(Color::new(172, 172, 172, 255)));
    }

    #[test]
    fn should_leave_pixels_untouched_for_zero_coverage() {
        // Zero coverage is the identity under source-over, so blitting it
        // (skipped or blended) must not change the destination.
        let mut fb = Framebuffer::new(2, 1);
        fb.clear(Color::WHITE);
        let bitmap = GlyphBitmap::new(vec![0, 255], 2, 1).expect("valid");
        fb.draw_glyph(&bitmap, 0, 0, INK);
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
        assert_eq!(fb.pixel(1, 0), Some(INK));
    }

    #[test]
    fn should_clip_glyph_partially_and_fully_off_canvas() {
        let mut fb = Framebuffer::new(4, 4);
        fb.clear(Color::WHITE);
        // 4x4 ink at (-2,-2): only the (0,0)..(1,1) quadrant is on-canvas.
        let big = GlyphBitmap::new(vec![255u8; 16], 4, 4).expect("valid");
        fb.draw_glyph(&big, -2, -2, INK);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(fb.pixel(x, y), Some(INK), "pixel ({x},{y})");
        }
        assert_eq!(fb.pixel(2, 2), Some(Color::WHITE));
        // Fully off-canvas: nothing painted, no panic.
        fb.draw_glyph(&big, 10, 10, INK);
        assert_eq!(fb.pixel(3, 3), Some(Color::WHITE));
        fb.draw_glyph(&big, -10, -10, INK);
        assert_eq!(fb.pixel(0, 0), Some(INK)); // still the earlier blit
    }

    #[test]
    fn should_ignore_empty_glyph_bitmap() {
        let mut fb = Framebuffer::new(2, 2);
        fb.clear(Color::WHITE);
        let empty = GlyphBitmap::new(Vec::new(), 0, 0).expect("empty is valid");
        fb.draw_glyph(&empty, 0, 0, INK);
        assert_eq!(fb.pixel(0, 0), Some(Color::WHITE));
    }

    #[test]
    fn should_rasterize_draw_glyph_in_paint_order() {
        let mut list = DisplayList::new();
        list.push(PaintOp::Clear {
            color: Color::WHITE,
        });
        list.push(PaintOp::DrawGlyph {
            bitmap: solid_bitmap(255),
            x: 0,
            y: 0,
            color: INK,
        });
        // A later semi-transparent blue rect over the ink's top-left pixel:
        // src (0,0,255,128) over (90,90,90,255) => out (44,44,172,255)
        // by the D23 truncating math.
        list.push(PaintOp::FillRect {
            rect: Rect::new(0, 0, 1, 1),
            color: Color::new(0, 0, 255, 128),
        });
        let mut fb = Framebuffer::new(4, 4);
        list.rasterize(&mut fb);
        assert_eq!(fb.pixel(0, 0), Some(Color::new(44, 44, 172, 255)));
        assert_eq!(fb.pixel(1, 0), Some(INK)); // glyph pixel the rect missed
        assert_eq!(fb.pixel(2, 0), Some(Color::WHITE));
    }
}
