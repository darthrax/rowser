//! The chrome band's pixel-art glyph surface (leg 150, docs/decisions.md D158).
//!
//! The band's text consumer (the omnibox — features.md C2's input slice)
//! needs to paint the entered text over the band rows. The hermetic page
//! font (D28 — the committed fixture font) maps only A/B/C/ä, so page-text
//! semantics cannot serve the band; and the band never rides the headless
//! gate references (the band-0 composite is byte-identical — D156), so the
//! band's own glyph surface is free of the D28 hermetic policy. The band's
//! glyphs are therefore **from-scratch pixel art** (the Tier-C shell-UI
//! discipline — the same posture the nav arrows ride, D157): a 3x5 grid
//! covering printable ASCII (0x20..=0x7E), one `[u8; 5]` row-bitmask per
//! glyph (bit 0 = the left column, bit 1 = the center, bit 2 = the right),
//! drawn at an integer scale (the omnibox rides scale 2 — the 6x10 px
//! readable shape inside the 28 px band).
//!
//! Unmapped characters (anything outside printable ASCII) paint the
//! `.notdef` hollow box — the visible-shape posture (the user sees that a
//! character arrived, even when the glyph surface does not carry it).
//!
//! The table is design data; the pins below lock the geometry + the
//! render vectors (the D44 measure-before-derive discipline — the glyph
//! art itself was settled by a render-and-inspect probe cycle, the D39
//! class, retired before the commit).

use rowser_render::{Color, Framebuffer, Rect};

/// The glyph grid's width in grid px (the D158 design value).
pub(crate) const GLYPH_WIDTH: u32 = 3;
/// The glyph grid's height in grid px (the D158 design value).
pub(crate) const GLYPH_HEIGHT: u32 = 5;
/// The gap between two glyphs in grid px (the D158 design value — the
/// per-glyph advance is `GLYPH_WIDTH + GLYPH_GAP`).
pub(crate) const GLYPH_GAP: u32 = 1;

/// The `.notdef` glyph: the hollow box (the visible-shape posture for
/// characters outside the printable-ASCII coverage).
pub(crate) const NOTDEF: [u8; 5] = [7, 5, 5, 5, 7];

/// The printable-ASCII glyph table — indexed by `codepoint - 0x20`, each
/// entry the five row bitmasks (bit 0 = left column, bit 1 = center,
/// bit 2 = right column; rows top to bottom).
const GLYPHS: [[u8; 5]; 0x7E - 0x20 + 1] = [
    [0, 0, 0, 0, 0], // ' '
    [2, 2, 2, 0, 2], // '!'
    [5, 5, 0, 0, 0], // '"'
    [5, 7, 5, 7, 5], // '#'
    [2, 6, 2, 3, 2], // '$'
    [5, 1, 2, 4, 5], // '%'
    [2, 5, 2, 5, 3], // '&'
    [2, 2, 0, 0, 0], // '''
    [2, 1, 1, 1, 2], // '('
    [2, 4, 4, 4, 2], // ')'
    [0, 5, 2, 5, 0], // '*'
    [0, 2, 7, 2, 0], // '+'
    [0, 0, 0, 2, 4], // ','
    [0, 0, 7, 0, 0], // '-'
    [0, 0, 0, 0, 2], // '.'
    [4, 4, 2, 1, 1], // '/'
    [7, 5, 5, 5, 7], // '0'
    [2, 3, 2, 2, 7], // '1'
    [3, 1, 2, 4, 7], // '2'
    [7, 1, 3, 1, 7], // '3'
    [5, 5, 7, 1, 1], // '4'
    [7, 1, 3, 4, 3], // '5'
    [3, 1, 7, 5, 3], // '6'
    [7, 4, 2, 2, 2], // '7'
    [2, 5, 2, 5, 2], // '8'
    [2, 5, 7, 4, 3], // '9'
    [0, 2, 0, 2, 0], // ':'
    [0, 2, 0, 2, 4], // ';'
    [4, 2, 1, 2, 4], // '<'
    [0, 7, 0, 7, 0], // '='
    [1, 2, 4, 2, 1], // '>'
    [7, 4, 2, 0, 2], // '?'
    [6, 5, 5, 1, 6], // '@'
    [2, 5, 7, 5, 5], // 'A'
    [3, 5, 3, 5, 3], // 'B'
    [6, 1, 1, 1, 6], // 'C'
    [3, 5, 5, 5, 3], // 'D'
    [7, 1, 3, 1, 7], // 'E'
    [7, 1, 3, 1, 1], // 'F'
    [6, 1, 5, 5, 6], // 'G'
    [5, 5, 7, 5, 5], // 'H'
    [7, 2, 2, 2, 7], // 'I'
    [4, 4, 4, 5, 2], // 'J'
    [5, 5, 3, 5, 5], // 'K'
    [1, 1, 1, 1, 7], // 'L'
    [5, 7, 7, 5, 5], // 'M'
    [5, 7, 5, 5, 5], // 'N'
    [2, 5, 5, 5, 2], // 'O'
    [3, 5, 3, 1, 1], // 'P'
    [2, 5, 5, 6, 4], // 'Q'
    [3, 5, 3, 5, 5], // 'R'
    [6, 1, 2, 4, 3], // 'S'
    [7, 2, 2, 2, 2], // 'T'
    [5, 5, 5, 5, 7], // 'U'
    [5, 5, 5, 5, 2], // 'V'
    [5, 5, 7, 7, 5], // 'W'
    [5, 5, 2, 5, 5], // 'X'
    [5, 5, 2, 2, 2], // 'Y'
    [7, 1, 2, 4, 7], // 'Z'
    [3, 1, 1, 1, 3], // '['
    [1, 1, 2, 4, 4], // '\'
    [6, 4, 4, 4, 6], // ']'
    [2, 5, 0, 0, 0], // '^'
    [0, 0, 0, 0, 7], // '_'
    [2, 1, 0, 0, 0], // '`'
    [0, 6, 5, 3, 6], // 'a'
    [1, 1, 3, 5, 3], // 'b'
    [0, 6, 1, 1, 6], // 'c'
    [4, 4, 6, 5, 6], // 'd'
    [0, 6, 7, 1, 6], // 'e'
    [4, 6, 1, 2, 2], // 'f'
    [0, 6, 5, 6, 4], // 'g'
    [1, 1, 3, 5, 5], // 'h'
    [2, 0, 2, 2, 2], // 'i'
    [4, 0, 4, 5, 2], // 'j'
    [1, 5, 3, 5, 1], // 'k'
    [1, 1, 1, 1, 1], // 'l'
    [0, 5, 7, 5, 5], // 'm'
    [0, 7, 5, 5, 5], // 'n'
    [0, 6, 5, 5, 6], // 'o'
    [1, 3, 5, 3, 1], // 'p'
    [4, 6, 5, 6, 4], // 'q'
    [0, 3, 1, 1, 1], // 'r'
    [0, 6, 1, 2, 3], // 's'
    [2, 7, 2, 2, 1], // 't'
    [0, 5, 5, 5, 3], // 'u'
    [0, 5, 5, 5, 2], // 'v'
    [0, 5, 7, 7, 5], // 'w'
    [0, 5, 2, 5, 0], // 'x'
    [0, 5, 5, 6, 4], // 'y'
    [0, 7, 2, 4, 7], // 'z'
    [6, 2, 1, 2, 6], // '{'
    [2, 2, 2, 2, 2], // '|'
    [3, 2, 4, 2, 3], // '}'
    [0, 3, 4, 0, 0], // '~'
];

/// The glyph bitmap for `c` — `None` when the character is outside the
/// printable-ASCII coverage (the caller paints [`NOTDEF`]).
#[must_use]
pub(crate) fn glyph_for(c: char) -> Option<[u8; 5]> {
    let code = u32::from(c);
    if (0x20..=0x7E).contains(&code) {
        GLYPHS.get((code - 0x20) as usize).copied()
    } else {
        None
    }
}

/// The per-glyph advance in px at `scale` — the glyph width + the gap
/// (the trailing gap rides: the caret pen sits one advance past the last
/// glyph's left edge).
#[must_use]
pub(crate) const fn advance(scale: u32) -> u32 {
    (GLYPH_WIDTH + GLYPH_GAP) * scale
}

/// Paints `text` over the framebuffer with its first glyph's top-left at
/// `(x, y)`, one `scale`-scaled 3x5 glyph per character, advancing one
/// [`advance`] per glyph. Pixels at or right of `clip_right` are skipped
/// (the partial glyph at the clip edge paints only its in-clip columns —
/// the per-row fill clamps its width). A zero scale is a no-op (the
/// injection-seam posture extends — the band-0 shape paints no text).
pub(crate) fn blit_text(
    fb: &mut Framebuffer,
    x: u32,
    y: u32,
    text: &str,
    color: Color,
    scale: u32,
    clip_right: u32,
) {
    if scale == 0 {
        return;
    }
    let mut pen = x;
    for c in text.chars() {
        if pen >= clip_right {
            break;
        }
        let rows = glyph_for(c).unwrap_or(NOTDEF);
        for (row_index, mask) in rows.into_iter().enumerate() {
            let row_y = y + row_index as u32 * scale;
            // The row's painted columns: each set bit is a `scale`-wide
            // block; the block clamps at the clip edge.
            for column in 0..GLYPH_WIDTH {
                if mask & (1 << column) == 0 {
                    continue;
                }
                let block_x = pen + column * scale;
                let block_right = (block_x + scale).min(clip_right);
                if block_x >= block_right {
                    continue;
                }
                fb.fill_rect(
                    Rect::new(block_x as i32, row_y as i32, block_right - block_x, scale),
                    color,
                );
            }
        }
        pen += advance(scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_carry_the_recorded_grid_geometry() {
        assert_eq!(GLYPH_WIDTH, 3, "the glyph grid is 3 px wide");
        assert_eq!(GLYPH_HEIGHT, 5, "the glyph grid is 5 px tall");
        assert_eq!(GLYPH_GAP, 1, "the inter-glyph gap is 1 px");
        assert_eq!(advance(1), 4, "the scale-1 advance is width + gap");
        assert_eq!(advance(2), 8, "the scale-2 advance is 8 px");
        assert_eq!(GLYPHS.len(), 0x7E - 0x20 + 1, "printable ASCII coverage");
    }

    #[test]
    fn should_map_the_printable_ascii_range_and_reject_the_rest() {
        // The coverage edges ride; the ranges outside do not.
        assert!(glyph_for(' ').is_some(), "space is covered");
        assert!(glyph_for('~').is_some(), "the tilde is covered");
        assert!(glyph_for('a').is_some(), "lowercase is covered");
        assert!(glyph_for('Z').is_some(), "uppercase is covered");
        assert!(glyph_for('7').is_some(), "digits are covered");
        // The non-ASCII shapes fall to .notdef (the caller paints the box).
        assert!(glyph_for('\u{e4}').is_none(), "ä is outside the coverage");
        assert!(
            glyph_for('\u{4e2d}').is_none(),
            "CJK is outside the coverage"
        );
        assert!(glyph_for('\t').is_none(), "control characters are outside");
        assert!(glyph_for('\u{1f600}').is_none(), "emoji are outside");
    }

    #[test]
    fn should_lock_the_known_glyph_shapes() {
        // The A shape: .X. / X.X / XXX / X.X / X.X.
        assert_eq!(glyph_for('A'), Some([2, 5, 7, 5, 5]));
        // The h shape: the left stem + the right bowl (the URL text's
        // most common letter — the D158 probe audit corrected the
        // mirrored stem side).
        assert_eq!(glyph_for('h'), Some([1, 1, 3, 5, 5]));
        // The f shape: the top-right hook + the left stem (the D158
        // probe audit corrected the mirrored hook side).
        assert_eq!(glyph_for('f'), Some([4, 6, 1, 2, 2]));
        // The space glyph is blank (the advance rides, the ink does not).
        assert_eq!(glyph_for(' '), Some([0, 0, 0, 0, 0]));
        // The .notdef box: the hollow rectangle.
        assert_eq!(NOTDEF, [7, 5, 5, 5, 7]);
        // The 'q'/'g' pair stays distinct (the bowl + the tail side).
        assert_ne!(glyph_for('g'), glyph_for('q'), "g and q differ");
        // The '2'/'Z' pair stays distinct (the rounded vs flat top).
        assert_ne!(glyph_for('2'), glyph_for('Z'), "2 and Z differ");
        // The 'c'/'o' pair stays distinct (the open vs closed right).
        assert_ne!(glyph_for('c'), glyph_for('o'), "c and o differ");
    }

    #[test]
    fn should_paint_the_glyph_blocks_at_the_scale() {
        let mut fb = Framebuffer::new(64, 32);
        let ink = Color::new(60, 60, 60, 255);
        // 'A' at (0, 0) scale 2: the top row's center column is grid px
        // (1, 0) → the block (2, 0, 2, 2).
        blit_text(&mut fb, 0, 0, "A", ink, 2, 64);
        assert_eq!(fb.pixel(2, 0), Some(ink), "the top row's center block");
        assert_eq!(
            fb.pixel(0, 0),
            Some(Color::TRANSPARENT),
            "the top row's left column is blank"
        );
        // The middle row (grid row 2 = XXX) rides the full width.
        assert_eq!(fb.pixel(0, 4), Some(ink), "the middle row's left block");
        assert_eq!(fb.pixel(4, 4), Some(ink), "the middle row's right block");
        // The second glyph's pen rides one advance (8 px) past.
        let mut fb2 = Framebuffer::new(64, 32);
        blit_text(&mut fb2, 0, 0, "AB", ink, 2, 64);
        assert_eq!(
            fb2.pixel(8 + 2, 0),
            Some(ink),
            "the second glyph's center block rides the advance"
        );
    }

    #[test]
    fn should_paint_the_notdef_box_for_unmapped_characters() {
        let mut fb = Framebuffer::new(64, 32);
        let ink = Color::new(60, 60, 60, 255);
        blit_text(&mut fb, 0, 0, "\u{e4}", ink, 1, 64);
        // The .notdef box: the top row is full, the sides ride, the
        // interior is blank.
        assert_eq!(fb.pixel(0, 0), Some(ink), "the box's top-left");
        assert_eq!(fb.pixel(2, 0), Some(ink), "the box's top-right");
        assert_eq!(fb.pixel(0, 1), Some(ink), "the box's left side");
        assert_eq!(
            fb.pixel(1, 1),
            Some(Color::TRANSPARENT),
            "the box's interior is blank"
        );
        assert_eq!(fb.pixel(2, 4), Some(ink), "the box's bottom-right");
    }

    #[test]
    fn should_clip_the_text_at_the_right_edge() {
        let mut fb = Framebuffer::new(64, 32);
        let ink = Color::new(60, 60, 60, 255);
        // The clip at x 8 cuts the second glyph entirely (its pen is 8).
        blit_text(&mut fb, 0, 0, "AB", ink, 2, 8);
        assert_eq!(
            fb.pixel(8, 0),
            Some(Color::TRANSPARENT),
            "the clipped glyph paints nothing"
        );
        // The partial glyph at the clip edge paints only its in-clip
        // columns: 'A' at (4, 0) scale 2 clipped at 9 — the glyph spans
        // x 4..10 (3 grid columns × 2 px); the middle row (XXX) rides
        // the clamped third column (x 8..9, one px) while the top row's
        // center column (x 6..8) rides fully in-clip.
        let mut fb2 = Framebuffer::new(64, 32);
        blit_text(&mut fb2, 4, 0, "A", ink, 2, 9);
        assert_eq!(fb2.pixel(4, 4), Some(ink), "the in-clip left column");
        assert_eq!(fb2.pixel(6, 0), Some(ink), "the fully in-clip center block");
        assert_eq!(
            fb2.pixel(8, 4),
            Some(ink),
            "the clamped third column rides one px"
        );
    }

    #[test]
    fn should_keep_a_zero_scale_as_a_no_op() {
        let mut fb = Framebuffer::new(64, 32);
        blit_text(&mut fb, 0, 0, "AB", Color::new(60, 60, 60, 255), 0, 64);
        assert_eq!(
            fb.pixel(0, 0),
            Some(Color::TRANSPARENT),
            "a zero scale paints nothing (the injection-seam posture)"
        );
    }
}
