//! Site-smoke content checks: per-fixture pixel assertions evaluated
//! against the headless `--render` output (leg 19, docs/decisions.md D38).
//!
//! The suite's lifecycle dimension (bounded spawn, clean exit) proves the
//! app survives each fixture; the content dimension proves the fixture's
//! *rendering* is sane: every fixture renders through the deterministic
//! pipeline to the D24 gate canvas and decodes to that canvas size, and
//! fixtures with a committed expectation table additionally pin exact
//! pixels, uniform regions, and ink presence.
//!
//! Expectations live in code ([`checks_for`]) keyed by fixture id, so they
//! are reviewed with the harness and type-checked; a fixture without an
//! entry still gets the baseline canvas checks. The fixture font maps only
//! A/B/C/ä (D28), so ink checks target the mapped glyphs and box-model
//! paint — wider glyph coverage is a recorded refinement.
//!
//! All evaluation is pure: [`evaluate`] reads an already-decoded
//! [`rowser_image::Image`] and returns human-readable failure messages
//! (empty = pass); IO and process spawning stay in the binary.

use rowser_image::Image;

/// The D24 gate canvas width the app renders at (`rowser-app`'s
/// `SAMPLE_WIDTH`). The harness fails loudly if the app's canvas changes:
/// a conscious update lands here with the change.
pub const CANVAS_WIDTH: u32 = 640;

/// The D24 gate canvas height the app renders at (`rowser-app`'s
/// `SAMPLE_HEIGHT`).
pub const CANVAS_HEIGHT: u32 = 360;

/// One committed pixel assertion against a rendered fixture.
///
/// Color expectations are opaque RGB triples: the pipeline rasterizes
/// every op over the opaque white canvas with source-over (D23/D30), so
/// rendered pixels always carry alpha 255; a non-opaque pixel is a
/// failure, not a tolerance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The pixel at `(x, y)` must equal `rgb`.
    Pixel {
        /// X coordinate in canvas px.
        x: u32,
        /// Y coordinate in canvas px.
        y: u32,
        /// Expected opaque RGB.
        rgb: [u8; 3],
    },
    /// Every pixel of the rect `(x, y, width, height)` must equal `rgb`
    /// (uniform region: no ink, no seams, no stray paint inside).
    Rect {
        /// Left edge in canvas px.
        x: u32,
        /// Top edge in canvas px.
        y: u32,
        /// Width in px.
        width: u32,
        /// Height in px.
        height: u32,
        /// Expected opaque RGB for every pixel.
        rgb: [u8; 3],
    },
    /// The rect `(x, y, width, height)` must contain at least one
    /// non-white pixel — ink (glyph or paint) is present in the region.
    Ink {
        /// Left edge in canvas px.
        x: u32,
        /// Top edge in canvas px.
        y: u32,
        /// Width in px.
        width: u32,
        /// Height in px.
        height: u32,
    },
}

/// The white canvas clear color (D35's `CANVAS_CLEAR`): the absence
/// signal for [`Check::Ink`] and uniform-region expectations.
const WHITE: [u8; 3] = [255, 255, 255];

/// Committed content expectations for fixture `id`: the assertions the
/// engine must satisfy for that fixture's render. Fixtures without an
/// entry get the baseline canvas checks only (empty slice).
///
/// Geometry derivations (v0 layout facts: body margin 0, no UA margins,
/// 16 px font lines at the fixture's line height, fixture font maps only
/// A/B/C/ä — unmapped glyphs are `.notdef` with empty bitmaps, D28/D34):
///
/// - `basic`: h1 "Basic page" starts with mapped 'B' at pen 0 (line
///   y 0..16); the paragraph starts with mapped 'A' (line y 16..32).
/// - `styles`: the box-model fixture — the paragraph text wraps to two
///   lines (~206 px in the 200 px content width), so the border box is
///   (20, 36, 224, 56): 2 px solid #333 strips, #eef interior; h1
///   "Styles" carries no mapped glyph.
/// - `links`: h1 (y 0..16) has no mapped glyph; li lines at y 16/32/48
///   — "Basic page" ('B') and "Back to top" ('B') carry ink, "Form"
///   does not; the trailing paragraph starts with 'A' (y 64..80).
/// - `layout-flex`: three #ddf divs (padding 12 + one 16 px text line =
///   40 px tall) as one flex row (leg 44, D52): 208 px items at
///   x 0/216/432 with 8 px white gaps; h1 "Flex layout" has no ink.
/// - `image`: the first paragraph starts with mapped 'A' (y 16..32);
///   h1 "Image" has none. `<img>`/`<svg>` paint nothing in v0.
/// - `text-rtl`: the Arabic paragraph carries no ink (unmapped);
///   the "Accents…" paragraph starts with mapped 'A' (y 32..48).
/// - `form`: the only mapped glyph is 'C' of the "Color" label — the
///   second inline segment's first line (y 32..48); every other label
///   is unmapped. Leg 25's control boxes paint: the checkbox (checked
///   seed) on the "Notify me" line (y 48..64) — a 16 px box at the
///   origin with the (4, 52, 8, 8) check-block; the "plan" radios on
///   the fieldset line (y 64..80) — free (checked) box (24, 64, 16, 16)
///   with the (30, 70, 4, 4) dot, pro (unchecked) box (72, 64, 16, 16)
///   border only. (The radios' pens carry the gap spaces: "Plan " and
///   "free " advance the pen 4.8 px past their ink — measured, D39.)
/// - `empty`/`lists`/`table`: no paintable content in v0 (no UA list
///   markers or table layout, no mapped glyphs) — the uniform white
///   canvas pins that nothing stray paints.
///
/// Batch 1 (leg 26) common-web shapes. Every painted region carries only
/// unmapped text, so each region is uniform and pinable as a `Rect`; the
/// geometry was measured from the render (probe), not hand-derived:
///
/// - `banner`: the #3366cc header bar (640x36 — 10 px padding around a
///   16 px line) over a white note line.
/// - `cards`: three #ffeedd cards (224x40 — 200 px content + 24 px
///   padding, one 16 px line) at y 10/70/130 (10 px margins, no
///   collapsing so the gaps add).
/// - `footer`: a 16 px white content line, then the #222222 footer bar
///   (640x32 — 8 px padding around a 16 px line).
/// - `hero`: the #1a73e8 hero (640x56 — 20 px padding around a 16 px
///   line), then the #fbbc04 cta (160x36) at (10, 66).
/// - `nested`: the #eeeeee outer (320x70) with the #cccccc inner
///   (100x30) at (20, 20); the outer band above the inner is pinned.
/// - `sidebar`: the #e8f0fe main (420x36) and #fce8e6 aside (220x36),
///   stacked with 8 px margins (v0 has no float/flex side-by-side).
/// - `swatches`: three 100x40 swatches (#ff0000/#00ff00/#0000ff) at
///   (6, 6/58/110) with 6 px margins.
/// - `typography`: the 32 px #ffffcc band (640x32 — the 32 px line
///   height) over a 16 px white line.
///
/// Batch 2 (leg 27) common-web shapes — the same discipline as batch 1:
/// geometry measured from the render (probe), painted regions carrying
/// only unmapped text so each is a uniform `Rect`. `article`'s heading is
/// the batch's one mapped-glyph (`ABC`) `Ink` pin.
///
/// - `article`: the h1 "ABC weekly review" ink at the line start
///   (y 0..16), then the #fff3e0 lede band (640x32 — 8 px padding
///   around a 16 px line) at y 16, then a white byline line.
/// - `blockquote`: the quote card's 2 px #90a4ae ring around a #eceff1
///   interior — border box (16, 16, 328, 44) (300 px content + 24 px
///   padding + 4 px border, one 16 px line), interior (18, 18, 324, 40).
/// - `progress`: the #26a69a fill (180x20 — 60% of the 300 px track's
///   content width, the batch's percentage-width pin) over the #cfd8dc
///   track remainder (120x20), both at (20, 36) under a white h1 line.
/// - `divider`: two 2 px #b0bec5 rules (full width) at y 16 and y 34
///   separated by a white 16 px line — the `hr` void element painted as
///   a fixed-height band.
/// - `code-block`: the #263238 sample band (616x36 — 640 minus 24 px
///   margins, 10 px padding around a 16 px line) at (12, 28) under a
///   white h1 line and a 12 px white gap.
/// - `notice`: the 1 px #f9a825 ring around a #fff8e1 interior — border
///   box (10, 26, 620, 38) (auto width minus 20 px margins, 10 px
///   padding, 1 px border, one 16 px line), interior (11, 27, 618, 36).
/// - `faq`: #e3f2fd dt bands (640x28) at y 8 and y 72 with #fafafa dd
///   bands (624x28 — the 16 px margin-left indent) at y 36 and y 100.
///   The second dt's y is the cursor after dd1 (64) plus its 8 px
///   margin-top — measured, not hand-derived (the hand derivation said
///   68; the probe caught it).
/// - `list-group`: three #f5f5f5 item bands (640x36 — 10 px padding
///   around a 16 px line) at y 4/48/92 with 8 px white gaps (4 px
///   margins each side, no collapsing).
///
/// Batch 3 (leg 28) common-web shapes — the same discipline: geometry
/// measured from the render (probe), painted regions carrying only
/// unmapped text, and every pinned region verified pixel-exact before
/// it was committed. Two measurement notes join the record: a block's
/// margin-bottom advances the next block's cursor (pricing-tiers' note
/// lands at y 258, not the hand-derived 248), and a parent's padding
/// shifts its inline children (search-results' titles ink at x 8, not
/// 0). The stats tiles' "42 " prefix advances the pen 9.6 px, not the
/// hand-derived 14.4 — the probe settled all three.
///
/// - `nav-menu`: the #263238 nav bar (640x40 — 12 px padding around a
///   16 px line) over the mapped-glyph h1 ink line and white content.
/// - `tabs`: the #37474f tab bar (640x36) over a 1 px #90a4ae ring
///   around a #fafafa panel interior (614x40 — border box (12, 48,
///   616, 42): auto width minus 24 px margins, 12 px padding, 1 px
///   border, one 16 px line).
/// - `breadcrumbs`: the #f5f5f5 trail band (640x32), a 2 px #cfd8dc
///   rule (the `hr` band convention), then the mapped-glyph note ink
///   line at y 34.
/// - `stats-row`: three #f8f9fa tiles (border box (8, y, 222, 38) —
///   200 px content + 20 px padding + 2 px border, one 16 px line) at
///   y 8/62/116 with 16 px white gaps; each tile's stat ink starts at
///   x 28 (the "42 " prefix's measured pen advance).
/// - `pricing-tiers`: three 1 px #b0bec5 tier cards (border box
///   (10, y, 302, 66)) at y 10/96/182 with 20 px white gaps, each
///   carrying a 300x28 #1a73e8 head band; the mapped-glyph note lands
///   at y 258 — the last tier's 10 px margin-bottom advances the
///   cursor (measured, not the hand-derived 248).
/// - `search-results`: the mapped-glyph h1 over three #f1f3f4 result
///   bands (640x48 — 8 px padding around two 16 px lines) at
///   y 22/82/142 with 12 px gaps; each band's title ink starts at
///   x 8 (the band's padding shifts its children — measured).
/// - `contact-block`: the 1 px #90a4ae ring around a #fafafa interior
///   (324x56 — border box (10, 26, 326, 58): 300 px content + 24 px
///   padding + 2 px border, two 16 px lines) under a mapped-glyph h1.
/// - `profile-card`: the 2 px #37474f ring around a #eceff1 interior
///   (border box (12, 28, 272, 80): 240 px content + 28 px padding +
///   4 px border, three 16 px lines); the name line's mapped-glyph
///   ink sits at (28, 44) and the two unmapped lines below pin the
///   interior's uniform band.
///
/// Batch 4 (leg 29) common-web shapes — the same discipline: geometry
/// measured from the render (row-profile probe), painted regions carrying
/// only unmapped text, and every pinned region verified pixel-exact
/// before it was committed. New measurement notes join the record: an
/// empty fixed-size band (`.dot`, `.ok`/`.warn`, the pagination pages)
/// paints its background over exactly its width x height; the
/// margin-bottom cursor lesson repeats twice more (timeline's note1
/// lands at y 44 — dot1's 4 px bottom margin plus its own 4 px top
/// margin; error-404's message line lands at y 64 after the code
/// band's 12 px bottom margin, putting the home band at y 92, not the
/// hand-derived 80); and the anti-alias fringe around mapped-glyph ink
/// (grayscale 204/245 px) shares colors with some band fills
/// (blog-index's #f5f5f5 h2 bands), so pinned regions stay clear of
/// the ink lines.
///
/// - `blog-index`: the mapped-glyph h1 over two #e0e0e0-ring post cards
///   (border box (8, 24/106, 624, 66)) each carrying a #f5f5f5 h2 band
///   (602x28 at y 35/117) over a white excerpt line.
/// - `cookie-banner`: the #263238 banner (640x80 — 14 px padding around
///   a 16 px line, an 8 px gap, and a 28 px accept band) with the
///   #4caf50 accept band (112x28 at (14, 38)) and the mapped-glyph
///   note ink at y 80.
/// - `error-404`: the #d32f2f code band (224x40 at (12, 12)) carrying
///   the mapped-glyph "ABC" ink (its uniform bottom padding band is
///   pinned), a white message line at y 64, then the #1a73e8 home band
///   (156x32 at (12, 92)) — the code band's margin-bottom advances the
///   cursor (measured).
/// - `footer-nav`: the mapped-glyph line over the #212121 footer (640x96
///   — 12 px padding around two 28 px rows with 4 px margins), each row
///   a #424242 band (616x28 at (12, 32/68)); the footer's top/bottom
///   padding strips pin the band color.
/// - `hero-badge`: the #0d47a1 hero (640x84 — 18 px padding around a
///   24 px badge, an 8 px gap, and a 16 px line) with the #ffab00 badge
///   (128x24 at (18, 18)) and the mapped-glyph title ink at (18, 50) —
///   the hero's padding shifts its children.
/// - `pagination`: the mapped-glyph h1 over three 60x28 page bands at
///   (4, 20/56/92) — #e3f2fd, #1a73e8 (the `.current` cascade
///   override), #e3f2fd — with 8 px white gaps.
/// - `status-board`: the mapped-glyph h1 over three #cfd8dc-ring rows
///   (border box (6, 22/84/146, 628, 50)) each carrying a 60x16 status
///   band at (15, 31/93/155) — #2e7d32 twice, #f9a825 once.
/// - `timeline`: the mapped-glyph h1 over three #1a73e8 dot bands
///   (16x16 at (4, 20/76/132)) alternating with #fafafa note bands
///   (632x24 at (4, 44/100/156)) — the 8 px dot-to-note gaps are the
///   dot's 4 px bottom margin plus the note's 4 px top margin.
///
/// Batch 7 (leg 35) commerce shapes — the same discipline (measure
/// before derive, unmapped text inside painted regions, every candidate
/// region pre-verified pixel-exact by the Check-semantics verification
/// script before encoding: 50/50 in one cycle). New measurement notes
/// join the record: per-side `border-bottom` paints nothing in v0 (the
/// leg-28 refinement — the dividers are `hr` bands); the stacked-block
/// gap lesson repeats (promo-strip's 20 px code-box gap is the strip's
/// 12 px bottom margin plus the code's 8 px top margin); and a radio's
/// label pen carries the gap space (the radio run owns it: "on " =
/// 14.4 px, so the label ink starts at pen + 15 — the D43 box overlaps
/// the label's first pixel column, the recorded refinement).
///
/// - `product-card`: the 1 px #b0bec5 card ring (border box (12, 12,
///   242, 184)) with a 200x80 #90a4ae photo band at (23, 23), the
///   mapped-glyph title ink at y 111, a 104x24 #e8f5e9 price band at
///   (23, 133) (unmapped price text keeps it uniform), and a 72x20
///   #1a73e8 CTA band at (23, 165).
/// - `product-row`: two #ffcc80 40x40 thumbs at (8, 8/107) under
///   mapped-glyph name ink at y 54/153, separated by a 1 px #e0e0e0
///   `hr` rule (300x1 at y 98).
/// - `cart-line`: two #b39ddb 32x32 thumbs at (8, 8/99) under
///   mapped-glyph name ink at y 46/137, separated by a 1 px #eeeeee
///   `hr` rule (300x1 at y 90).
/// - `cart-summary`: the mapped-glyph head ink at y 12 over two white
///   unmapped lines (240x24 at y 32/57) bracketing 1 px #e0e0e0 `hr`
///   rules (y 56/81), then a 240x28 #e8f5e9 total band at y 88.
/// - `order-confirmed`: the mapped-glyph h1 ink at y 0 over a #2e7d32
///   ring's #e8f5e9 band (border box (0, 24, 298, 34) — 280 px
///   content + 16 px padding + 2 px border; the unmapped text keeps
///   the interior uniform), then a 168x24 #fff8e1 num band at (0, 66)
///   (unmapped digits).
/// - `shipping-options`: the 1 px #bdbdbd panel ring (border box
///   (12, 12, 302, 94)) with three 16x16 D43 radio boxes at
///   (23, 23/39/55) — the first checked (4x4 dot at (29, 29)); the
///   label ink starts at x 39 (the radio run owns the gap space:
///   "on " = 14.4 px from pen 23 — measured).
/// - `promo-strip`: the #37474f strip (384x40 at (12, 12) — 360 px
///   content + 24 px padding, unmapped text) over a 20 px gap to the
///   #ffb300-ring code box (border box (0, 72, 106, 26) — 96 px
///   content + 8 px padding + 2 px border, unmapped digits), then the
///   mapped-glyph fine-print ink at y 106.
/// - `review-card`: the 1 px #e0e0e0 card ring (border box (12, 12,
///   322, 76)) with the mapped-glyph name ink at y 23, an 80x8
///   #ffc107 stars band at (23, 47), and a white unmapped body line
///   at y 61.
///
/// Batch 8 (leg 36) media and utility shapes — the same discipline
/// (measure before derive, unmapped text inside painted regions, every
/// candidate region pre-verified pixel-exact by the Check-semantics
/// verification script before encoding: 53/53 in one cycle). New
/// measurement notes join the record: the empty fixed-size band
/// convention generalizes to %-width skeleton bands (60/40/80% of 640 =
/// 384/256/512 — loading-skeleton); the border-box rule repeats on two
/// new rings (keycap 32+8+2 = 42 wide, toast 280+16+2 = 298 wide);
/// the AA-fringe lesson repeats on three new band colors (avatar's
/// #7986cb, badge's #607d8b, toast's #eceff1 — the fringe shares the
/// band color, so pinned Rects stay clear of ink lines); a nested
/// fixed band paints at the parent margin offset (video-player's play
/// band at (86, 86) = player (12, 12) + 74 margin); an auto-width
/// padded block fills the full canvas width (code-diff's 640-wide
/// bands); the stacked-block gap rule repeats (badge gaps 8 = mb 4 +
/// mt 4; skeleton and toast gaps 12 = mb 6 + mt 6).
///
/// - `video-player`: the #212121 player band (320x180 at (12, 12))
///   split by the 32x32 #fafafa play band at (86, 86) into two Rects,
///   then the mapped-glyph title ink at y 212 (gap = player mb 12 +
///   title mt 8).
/// - `image-gallery`: the mapped-glyph h1 ink over two 120x80 #90a4ae
///   photo bands at (8, 24/148), bracketed by white caption gaps (the
///   unmapped caption text paints nothing).
/// - `avatar-list`: two 24x24 #7986cb avatar bands at (4, 20/76)
///   carrying mapped-glyph ink over the band (core Pixel at (7, 21);
///   the Ink region x 4-11; the band Rect right of the ink at x 12-27),
///   separated by the white name gap.
/// - `kbd-shortcuts`: two keycap border boxes (42x26 at (4, 20/78) —
///   32 px content + 8 px padding + 2 px border) with the #9e9e9e ring
///   pinned by side Pixels and the uniform #fafafa interior (the
///   unmapped key text keeps it clean), over the white desc gap.
/// - `badge-row`: badge 1 #607d8b (72x20 at (4, 20)) with the mapped
///   "ABC" ink (Rect right of the ink at x 29-75; core Pixel at
///   (7, 21)), then the .hot/.new source-order overrides as uniform
///   bands (#e53935 at y 48, #43a047 at y 76 — unmapped text).
/// - `loading-skeleton`: three #eeeeee bands at 60/40/80% of 640 =
///   384/256/512 px at x 6, y 22/50/78, height 16, over the mapped
///   h1 ink and white gaps.
/// - `code-diff`: full-width (640) 24 px rows — add #e8f5e9 at y 40/88,
///   del #ffebee at y 64 — over the white ctx-line gap (unmapped code,
///   no background) and the mapped h1 ink.
/// - `notification-stack`: two toast border boxes (298x54 at (6,
///   22/88) — 280 px content + 16 px padding + 2 px border) with the
///   #b0bec5 ring pinned by side Pixels; toast 1's #eceff1 interior
///   split around the title ink (Ink at (15, 31); core Pixel at
///   (18, 32)); toast 2's interior fully uniform (unmapped).
///
/// Batch 9 (leg 37) data and productivity shapes — the same discipline
/// (measure before derive, unmapped text inside painted regions, every
/// candidate region pre-verified pixel-exact by the Check-semantics
/// verification script before encoding: 53/53 in one cycle). New
/// measurement notes join the record: the empty fixed-size band
/// convention generalizes to %-width chart bars (75/50/25/60% of 640 =
/// 480/320/160/384 — chart-bars) and thin day bands (calendar-week's
/// 200x12); the border-box rule repeats on full-width rows (file-list's
/// auto-width 640-wide ring: border 1 + padding 6 + band 10 + padding
/// 6 + border 1 = 24 tall); the nested-band convention extends to
/// border+padding offsets (file-list's name band at border 1 + padding
/// 6; toolbar's btn at bar padding 8 + btn margin 4; toc's panel head/
/// items at border 1 + padding 8); mapped-glyph ink over a painted
/// dark band stays pinnable (kanban's h1 "ABC" core Pixel black over
/// #455a64 — the batch-5/8 fact on a fourth surface); the last
/// child's margin-bottom stays inside a bordered+padded parent (toc's
/// panel: the item's trailing mb 4 fits the panel content box — the
/// batch-6 details fact on a border panel); the stacked-block gap rule
/// repeats (calendar/file-list gaps 8 = mb 4 + mt 4; kanban 12 = mb 6 +
/// mt 6); a padded heading band paints padding + line + padding (kanban
/// h1: 8 + 16 + 8 = 32 tall, full 640 width).
///
/// - `calendar-week`: five 200x12 day bands at y 20/40/60/80/100 —
///   plain #b0bec5, the .today override (#26a69a at y 60), the .weekend
///   override twice (#ffcc80 at y 80/100), over the mapped h1 ink.
/// - `chart-bars`: four %-width bars at x 0 — 75/50/25% #42a5f5 at y
///   20/42/64 (480/320/160 px) and the 60% #ef5350 accent at y 86
///   (384 px), height 14, over the mapped h1 ink.
/// - `file-list`: three full-width border rings (640x24 at y
///   20/52/84 — 1 border + 6 padding + 10 band + 6 padding + 1 border)
///   each carrying a 160x10 #cfd8dc name band at (7, row+7); the ring
///   pinned by top/bottom/right Pixels, the row gap (mb 4 + mt 4 = 8)
///   white.
/// - `kanban-column`: the padded dark h1 band (640x32, "ABC" ink core
///   Pixel at (10, 9) over #455a64) over three card rings (258x48 at y
///   46/106/166 — 240 px content + 16 px padding + 2 px border), each
///   with a 240x8 #78909c title band at (9, card+9) and a uniform white
///   interior below (the unmapped task text paints nothing).
/// - `release-notes`: two 120x16 version bands at y 22/66 — #7e57c2
///   and the .latest override (#00c853) — separated by the white note
///   gaps (unmapped text; ver mb 6 + line 16 + ver mt 6 = 28).
/// - `sitemap`: two 140x14 #546e7a heading bands at y 24/110 (margin
///   8px 0 4px 0) over the white link-line gaps (unmapped text).
/// - `toc`: the bordered panel (218x110 at (0, 16) — 200 px content +
///   16 px padding + 2 px border) with the ring pinned by four border
///   Pixels, the 200x12 #37474f panel head at (9, 25), and the 200x10
///   #eceff1 item bands at (9, 49/67) — the panel height carries the
///   last item's trailing mb 4 inside the padded content box.
/// - `toolbar`: the full-width dark bar (640x64 at y 16 — padding 8 +
///   two 24 px btn rows + padding 8) with the two 64x16 #78909c btns
///   at (12, 28/52) — bar padding 8 + btn margin 4 — and the white doc
///   gap (bar mb 10) below.
///
/// Batch 10 (leg 38) common-web interaction and state shapes — the same
/// discipline (measure before derive, unmapped text inside painted
/// regions, every candidate region pre-verified pixel-exact by the
/// Check-semantics verification script before encoding: 61/61 in one
/// cycle). New measurement notes join the record: the value-less
/// checkbox's "on " placeholder carries a 14.4 px pen advance (o 4.8 +
/// n 4.8 + space 4.8), so a checklist label's "ABC" ink starts at pen
/// 14.4 and the D43 16 px box overlaps the label's first pixel column
/// — the batch-7 fact, now pinned with the label Ink region right of
/// the box (x 16+); the glyph core over the darkest band yet stays
/// pinnable (glossary's dt "ABC" core Pixel black over #37474f — the
/// batch-5/8/9 fact on a fifth surface; the AA fringe blends with the
/// band at 44,56,63 / 52,68,75, so the band Rects stay right of the
/// ink); dt/dd glossary pairs lay out as stacked blocks (a dt band
/// paints padding 4 + line 16 + padding 4 = 24 tall; a dd line carries
/// only unmapped text — white); alternating zebra rows paint only the
/// odd band (the even row's unmapped text paints nothing — white);
/// the border-box rule repeats on three more panel surfaces
/// (author-bio 320+20+2, cta-panel 400+24+2, empty-state 300+32+2);
/// the empty fixed-size band convention repeats (load-more rows
/// 640x24 and the 120x20 more band; author-bio's 40x40 avatar and
/// 8 px role band; empty-state's 32x32 icon); the stacked-block gap
/// rule repeats (load-more row gaps 6 = mb 6; avatar gap 8 = mb 8;
/// icon gap 10 = mb 10).
///
/// - `author-bio`: the bordered byline panel (342x116 at (0, 0) — 320
///   px content + 20 px padding + 2 px border) with the 40x40 #90a4ae
///   avatar band at (11, 11), the mapped h3 "ABC" ink at the content
///   pen (11, 59), the 320x8 #eceff1 role band at (11, 75), and the
///   white mb gaps (avatar mb 8; role mb 6 then the unmapped bio
///   line).
/// - `media-object`: the 160x90 #b0bec5 thumb band at (0, 0) over the
///   white mb-8 gap, the mapped h2 "ABC" ink at (0, 98), and the two
///   unmapped paragraph lines (white) — the stacked thumbnail shape
///   (no flex in v0, the batch-1 sidebar fact).
/// - `cta-panel`: the #1a73e8-bordered panel (426x74 at (0, 0)) with
///   the mapped h2 "ABC" ink at the content pen (13, 13), the white p1
///   line right of the ink, and the mapped button "ABC" ink at (13,
///   45) — a button's value text blits like any control run (D41).
/// - `load-more-list`: three full-width 640x24 #eceff1 rows at y
///   16/46/76 (mb 6 gaps) over the mapped h1 ink, and the 120x20
///   #1a73e8 more band at (0, 106) — the feed tail shape.
/// - `glossary`: three full-width 640x24 #37474f dt bands at y
///   0/48/96 (padding 4 + line + padding 4) each carrying the mapped
///   "ABC" ink at pen 4 with the core Pixel black over the dark band
///   (the fifth dark-surface fact), separated by the white dd lines
///   (unmapped text, padding-only blocks).
/// - `empty-state`: the #bdbdbd-bordered panel (334x124 at (0, 0))
///   with the 32x32 #e0e0e0 icon band at (17, 17), the white mb-10
///   gap, and the mapped h2 "ABC" ink at the content pen (17, 59).
/// - `checklist`: three 16x16 D43 checkbox boxes at (0, 0/16/32) —
///   the two checked boxes pinned by the top/bottom border Pixels and
///   the (8, 8)/(8, 24) check-mark Pixels, the unchecked box by the
///   left border Pixel and the uniform white interior Rect (no mark;
///   the region stops at x 13, clear of the label's AA fringe at x
///   14) — with the mapped label "ABC" ink right of the box at x 16
///   (the "on " 14.4 px pen; the box overlaps the label's first
///   pixel column, the batch-7 fact).
/// - `zebra-rows`: four 640x28 rows (padding 6 + line + padding 6) —
///   the odd #f5f5f5 bands at y 0/56 pinned, the even rows white
///   (unmapped text paints nothing), over the white tail.
///
/// Batch 11 (leg 39) structural combinations and adjacency — the same
/// discipline (measure before derive, unmapped text inside painted
/// regions, every candidate region pre-verified pixel-exact by the
/// Check-semantics verification script before encoding: 72/72 in one
/// cycle — the one correction was the probe reader misreading a
/// collapsed row profile, not a render). New measurement notes join
/// the record: a nested border ring lands at the border+padding
/// offset (nested-panel's inner ring at 11 = outer border 1 + padding
/// 10, its band at 20 = inner border 1 + padding 8 — the batch-9
/// convention on a double ring); percentages resolve against the
/// containing block's content width even under a bordered+padded
/// parent (padded-percent: 50% of 300 = 150 at x 11, 25% = 75 — the
/// content-box sizing fact, padding not subtracted, now pinned);
/// whitespace text parts between control runs are kept and advance
/// the pen (button-pair: the kept 4.8 px space puts button 2's pen at
/// 22.4 = 17.6 + 4.8, the white x 16..21 gap pins the arithmetic —
/// unlike D45's normalized-away empty parts); a password's value
/// blits unmasked like any text value (password-input — D45's
/// recorded refinement made concrete); the glyph core over a sixth
/// dark surface stays pinnable (footer #212121 core Pixel black at
/// (11, 25); the AA fringe blends with the band at 31,31,31 /
/// 26,26,26); greedy line breaking wraps mapped text at the panel
/// width (text-wrap-ink: three "ABC" groups lay at 96 px of advance —
/// 100.8 px with the trailing space — inside 120, a fourth would
/// need 129.6; both lines' ink at x 0..91, the trailing space never
/// pulls the next group up); an inline span's background does
/// not paint (span-highlight: the span region shows the parent #ffe082
/// band, not the span's #26a69a — D39's recorded refinement made
/// concrete; the AA fringe over #ffe082 blends at 245,215,124 /
/// 204,179,104); font-size scales the line band and the glyph
/// together (heading-scale: 24/20/16 px font-size paints 24/20/16 px
/// tall bands — em height 1.0 × font-size — and the A core/advance
/// scale with it: 8.0/12.0 px cores at 16/24 px; the #fff3e0 fringe
/// 204,194,179 repeats — the batch-8 fact on a heading surface).
///
/// - `nested-panel`: the double border ring — outer ring (322x52 at
///   (0, 0) — 300 px content + 20 px padding + 2 px border) with the
///   inner ring (218x30 at (11, 11) — 200 + 16 + 2) at the border+
///   padding offset, the 150x12 #eceff1 band at (20, 20) = inner
///   border 1 + padding 8, and the white outer-interior gap right of
///   the band.
/// - `empty-panel`: the childless bordered panel — the 202x62 ring
///   (200 + 2, 60 + 2) pinned by four border Pixels over the uniform
///   white interior (the border-box rule on an empty panel).
/// - `padded-percent`: the 150x14 #1a73e8 half band at (11, 11) and
///   the 75x14 #34a853 quarter band at (11, 31) (mt 6 gap) — 50%/25%
///   of the 300 px content width under a bordered+padded parent
///   (padding not subtracted), the content right of the half band
///   white.
/// - `button-pair`: two control runs on one line — button 1's "AB"
///   ink at pen 0, the kept space's white gap at x 16..21, button 2's
///   ink at x 22..37 (pen 22.4); the trailing unmapped p line white.
/// - `password-input`: the label "ABC" ink at pen 0 (ends 28.8), the
///   kept space gap (x 25..32), and the password value "AB" ink at
///   pen 33.6 — the value blits unmasked (D45's refinement, made
///   concrete).
/// - `footer-dark-ink`: the full-width #212121 footer band (640x32 at
///   y 16 — padding 8 + line + padding 8) with the mapped "ABC" core
///   Pixel black over the dark band at (11, 25) (the sixth
///   dark-surface fact), the band strips right of the ink uniform,
///   over the mapped p-line ink above.
/// - `text-wrap-ink`: the 120 px panel wrapping six "ABC" groups 3+3
///   — both lines' ink at x 0..91 (line 2's A core at (3, 17)), the
///   white tails right of each line's ink.
/// - `span-highlight`: the #ffe082 padded band (640x32) with the
///   mapped "ABC" ink at content pen 8 (core black over the band) and
///   the span region (x 37..56) showing the parent band — the inline
///   background does not paint (D39's refinement, made concrete).
/// - `heading-scale`: the 24/20/16 px font-size bands (24/20/16 px
///   tall — em height 1.0 × font-size) each carrying the scaled "ABC"
///   ink (24 px core x 2..9 at 12.0 px advance; 20 px core x 1..8;
///   16 px core x 1..6) over the unmapped p line's ink below.
/// - `data-table` (leg 43, D51): the table layout algorithm's first
///   painted fixture — the 402x96 `#37474f` border ring (1 px strips,
///   the border-box rule on a table), the th row's uniform dark band
///   (border color == background color; the unmapped "100" cell stays
///   clean), the white "ABC" core over the dark header (the batch-9
///   dark-surface fact on a seventh surface; the AA fringe blends at
///   95,107,114 / 62,78,85), the td `#90a4ae` rings over white
///   interiors (the unmapped digits paint nothing), and the caption's
///   black "ABC" ink over white. All 14 regions probe-verified
///   pixel-exact before encoding (leg-31 discipline).
#[must_use]
pub fn checks_for(id: &str) -> &'static [Check] {
    match id {
        "basic" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 0,
                y: 16,
                width: 64,
                height: 16,
            },
        ],
        "empty" | "lists" | "table" => &[Check::Rect {
            x: 0,
            y: 0,
            width: CANVAS_WIDTH,
            height: CANVAS_HEIGHT,
            rgb: WHITE,
        }],
        "form" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Ink {
                x: 0,
                y: 32,
                width: 64,
                height: 16,
            },
            // Leg 25: the control boxes — the checkbox (checked seed)
            // and the two "plan" radios (free checked, pro unchecked).
            Check::Pixel {
                x: 0,
                y: 48,
                rgb: [0, 0, 0],
            }, // the checkbox box's top border
            Check::Pixel {
                x: 8,
                y: 56,
                rgb: [0, 0, 0],
            }, // the check-block's interior
            Check::Pixel {
                x: 8,
                y: 49,
                rgb: WHITE,
            }, // the box interior above the mark: no stray ink
            Check::Pixel {
                x: 24,
                y: 64,
                rgb: [0, 0, 0],
            }, // the free radio box's top border
            Check::Pixel {
                x: 32,
                y: 72,
                rgb: [0, 0, 0],
            }, // the free radio's checked dot
            Check::Pixel {
                x: 27,
                y: 67,
                rgb: WHITE,
            }, // the free radio interior: no stray ink
            Check::Pixel {
                x: 72,
                y: 64,
                rgb: [0, 0, 0],
            }, // the pro radio box's top border
            Check::Pixel {
                x: 80,
                y: 72,
                rgb: WHITE,
            }, // the pro radio: unchecked, no mark
        ],
        "image" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Ink {
                x: 0,
                y: 16,
                width: 64,
                height: 16,
            },
        ],
        "layout-flex" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            // Leg 44 (D52): the flex row — three 208 px #ddf items with
            // 8 px white gaps between them, all 40 px tall.
            Check::Rect {
                x: 0,
                y: 16,
                width: 208,
                height: 40,
                rgb: [221, 221, 255],
            },
            Check::Rect {
                x: 208,
                y: 16,
                width: 8,
                height: 40,
                rgb: WHITE,
            },
            Check::Rect {
                x: 216,
                y: 16,
                width: 208,
                height: 40,
                rgb: [221, 221, 255],
            },
            Check::Rect {
                x: 424,
                y: 16,
                width: 8,
                height: 40,
                rgb: WHITE,
            },
            Check::Rect {
                x: 432,
                y: 16,
                width: 208,
                height: 40,
                rgb: [221, 221, 255],
            },
            Check::Rect {
                x: 0,
                y: 56,
                width: 640,
                height: CANVAS_HEIGHT - 56,
                rgb: WHITE,
            },
        ],
        "links" => &[
            Check::Ink {
                x: 0,
                y: 16,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Ink {
                x: 0,
                y: 48,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 0,
                y: 64,
                width: 64,
                height: 16,
            },
        ],
        "styles" => &[
            Check::Pixel {
                x: 100,
                y: 50,
                rgb: [238, 238, 255],
            },
            Check::Pixel {
                x: 20,
                y: 36,
                rgb: [51, 51, 51],
            },
            Check::Pixel {
                x: 242,
                y: 50,
                rgb: [51, 51, 51],
            },
            Check::Pixel {
                x: 300,
                y: 300,
                rgb: WHITE,
            },
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: WHITE,
            },
            Check::Rect {
                x: 20,
                y: 36,
                width: 224,
                height: 2,
                rgb: [51, 51, 51],
            },
            Check::Rect {
                x: 242,
                y: 38,
                width: 2,
                height: 52,
                rgb: [51, 51, 51],
            },
            Check::Rect {
                x: 20,
                y: 90,
                width: 224,
                height: 2,
                rgb: [51, 51, 51],
            },
            Check::Rect {
                x: 20,
                y: 38,
                width: 2,
                height: 52,
                rgb: [51, 51, 51],
            },
        ],
        "text-rtl" => &[
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Ink {
                x: 0,
                y: 32,
                width: 64,
                height: 16,
            },
        ],
        // --- Batch 1 (leg 26): common-web shapes ---------------------------
        // Geometry measured from the render (probe); painted regions carry
        // only unmapped text, so each is a uniform rect. See the doc note.
        "banner" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 36,
                rgb: [0x33, 0x66, 0xcc],
            },
            Check::Rect {
                x: 0,
                y: 36,
                width: 640,
                height: CANVAS_HEIGHT - 36,
                rgb: WHITE,
            },
        ],
        "cards" => &[
            Check::Rect {
                x: 10,
                y: 10,
                width: 224,
                height: 40,
                rgb: [0xff, 0xee, 0xdd],
            },
            Check::Rect {
                x: 10,
                y: 70,
                width: 224,
                height: 40,
                rgb: [0xff, 0xee, 0xdd],
            },
            Check::Rect {
                x: 10,
                y: 130,
                width: 224,
                height: 40,
                rgb: [0xff, 0xee, 0xdd],
            },
            Check::Rect {
                x: 234,
                y: 0,
                width: CANVAS_WIDTH - 234,
                height: CANVAS_HEIGHT,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 170,
                width: 640,
                height: CANVAS_HEIGHT - 170,
                rgb: WHITE,
            },
        ],
        "footer" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 32,
                rgb: [0x22, 0x22, 0x22],
            },
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: CANVAS_HEIGHT - 48,
                rgb: WHITE,
            },
        ],
        "hero" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 56,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 10,
                y: 66,
                width: 160,
                height: 36,
                rgb: [0xfb, 0xbc, 0x04],
            },
            Check::Rect {
                x: 170,
                y: 66,
                width: CANVAS_WIDTH - 170,
                height: 36,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 102,
                width: 640,
                height: CANVAS_HEIGHT - 102,
                rgb: WHITE,
            },
        ],
        "nested" => &[
            Check::Rect {
                x: 20,
                y: 20,
                width: 100,
                height: 30,
                rgb: [0xcc, 0xcc, 0xcc],
            },
            Check::Rect {
                x: 0,
                y: 0,
                width: 320,
                height: 20,
                rgb: [0xee, 0xee, 0xee],
            },
            Check::Rect {
                x: 320,
                y: 0,
                width: CANVAS_WIDTH - 320,
                height: CANVAS_HEIGHT,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 70,
                width: 320,
                height: CANVAS_HEIGHT - 70,
                rgb: WHITE,
            },
        ],
        "sidebar" => &[
            Check::Rect {
                x: 8,
                y: 8,
                width: 420,
                height: 36,
                rgb: [0xe8, 0xf0, 0xfe],
            },
            Check::Rect {
                x: 8,
                y: 60,
                width: 220,
                height: 36,
                rgb: [0xfc, 0xe8, 0xe6],
            },
            Check::Rect {
                x: 428,
                y: 8,
                width: CANVAS_WIDTH - 428,
                height: 88,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 96,
                width: 640,
                height: CANVAS_HEIGHT - 96,
                rgb: WHITE,
            },
        ],
        "swatches" => &[
            Check::Rect {
                x: 6,
                y: 6,
                width: 100,
                height: 40,
                rgb: [0xff, 0x00, 0x00],
            },
            Check::Rect {
                x: 6,
                y: 58,
                width: 100,
                height: 40,
                rgb: [0x00, 0xff, 0x00],
            },
            Check::Rect {
                x: 6,
                y: 110,
                width: 100,
                height: 40,
                rgb: [0x00, 0x00, 0xff],
            },
            Check::Rect {
                x: 106,
                y: 6,
                width: CANVAS_WIDTH - 106,
                height: 144,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 150,
                width: 640,
                height: CANVAS_HEIGHT - 150,
                rgb: WHITE,
            },
        ],
        "typography" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 32,
                rgb: [0xff, 0xff, 0xcc],
            },
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: CANVAS_HEIGHT - 48,
                rgb: WHITE,
            },
        ],
        // --- Batch 2 (leg 27): common-web shapes ---------------------------
        // Geometry measured from the render (probe); painted regions carry
        // only unmapped text, so each is a uniform rect. See the doc note.
        "article" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 32,
                rgb: [0xff, 0xf3, 0xe0],
            },
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: CANVAS_HEIGHT - 48,
                rgb: WHITE,
            },
        ],
        "blockquote" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 16,
                y: 16,
                width: 328,
                height: 2,
                rgb: [0x90, 0xa4, 0xae],
            },
            Check::Rect {
                x: 16,
                y: 16,
                width: 2,
                height: 44,
                rgb: [0x90, 0xa4, 0xae],
            },
            Check::Rect {
                x: 342,
                y: 16,
                width: 2,
                height: 44,
                rgb: [0x90, 0xa4, 0xae],
            },
            Check::Rect {
                x: 16,
                y: 58,
                width: 328,
                height: 2,
                rgb: [0x90, 0xa4, 0xae],
            },
            Check::Rect {
                x: 18,
                y: 18,
                width: 324,
                height: 40,
                rgb: [0xec, 0xef, 0xf1],
            },
            Check::Rect {
                x: 0,
                y: 60,
                width: 640,
                height: CANVAS_HEIGHT - 60,
                rgb: WHITE,
            },
        ],
        "code-block" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 12,
                rgb: WHITE,
            },
            Check::Rect {
                x: 12,
                y: 28,
                width: 616,
                height: 36,
                rgb: [0x26, 0x32, 0x38],
            },
            Check::Rect {
                x: 0,
                y: 64,
                width: 640,
                height: CANVAS_HEIGHT - 64,
                rgb: WHITE,
            },
        ],
        "divider" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 2,
                rgb: [0xb0, 0xbe, 0xc5],
            },
            Check::Rect {
                x: 0,
                y: 18,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 34,
                width: 640,
                height: 2,
                rgb: [0xb0, 0xbe, 0xc5],
            },
            Check::Rect {
                x: 0,
                y: 36,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 52,
                width: 640,
                height: CANVAS_HEIGHT - 52,
                rgb: WHITE,
            },
        ],
        "faq" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 8,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 8,
                width: 640,
                height: 28,
                rgb: [0xe3, 0xf2, 0xfd],
            },
            Check::Rect {
                x: 16,
                y: 36,
                width: 624,
                height: 28,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 36,
                width: 16,
                height: 28,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 64,
                width: 640,
                height: 8,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 72,
                width: 640,
                height: 28,
                rgb: [0xe3, 0xf2, 0xfd],
            },
            Check::Rect {
                x: 16,
                y: 100,
                width: 624,
                height: 28,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 100,
                width: 16,
                height: 28,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 128,
                width: 640,
                height: CANVAS_HEIGHT - 128,
                rgb: WHITE,
            },
        ],
        "list-group" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 4,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 4,
                width: 640,
                height: 36,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 0,
                y: 40,
                width: 640,
                height: 8,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: 36,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 0,
                y: 84,
                width: 640,
                height: 8,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 92,
                width: 640,
                height: 36,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 0,
                y: 128,
                width: 640,
                height: CANVAS_HEIGHT - 128,
                rgb: WHITE,
            },
        ],
        "notice" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 10,
                y: 26,
                width: 620,
                height: 1,
                rgb: [0xf9, 0xa8, 0x25],
            },
            Check::Rect {
                x: 10,
                y: 26,
                width: 1,
                height: 38,
                rgb: [0xf9, 0xa8, 0x25],
            },
            Check::Rect {
                x: 629,
                y: 26,
                width: 1,
                height: 38,
                rgb: [0xf9, 0xa8, 0x25],
            },
            Check::Rect {
                x: 10,
                y: 63,
                width: 620,
                height: 1,
                rgb: [0xf9, 0xa8, 0x25],
            },
            Check::Rect {
                x: 11,
                y: 27,
                width: 618,
                height: 36,
                rgb: [0xff, 0xf8, 0xe1],
            },
            Check::Rect {
                x: 0,
                y: 64,
                width: 640,
                height: CANVAS_HEIGHT - 64,
                rgb: WHITE,
            },
        ],
        "progress" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 20,
                y: 36,
                width: 180,
                height: 20,
                rgb: [0x26, 0xa6, 0x9a],
            },
            Check::Rect {
                x: 200,
                y: 36,
                width: 120,
                height: 20,
                rgb: [0xcf, 0xd8, 0xdc],
            },
            Check::Rect {
                x: 0,
                y: 56,
                width: 640,
                height: CANVAS_HEIGHT - 56,
                rgb: WHITE,
            },
        ],
        "breadcrumbs" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 32,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 2,
                rgb: [0xcf, 0xd8, 0xdc],
            },
            Check::Ink {
                x: 0,
                y: 34,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 50,
                width: 640,
                height: CANVAS_HEIGHT - 50,
                rgb: WHITE,
            },
        ],
        "contact-block" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Pixel {
                x: 10,
                y: 26,
                rgb: [0x90, 0xa4, 0xae],
            }, // the card ring's top-left corner
            Check::Rect {
                x: 11,
                y: 27,
                width: 324,
                height: 56,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 84,
                width: 640,
                height: CANVAS_HEIGHT - 84,
                rgb: WHITE,
            },
        ],
        "nav-menu" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 40,
                rgb: [0x26, 0x32, 0x38],
            },
            Check::Ink {
                x: 0,
                y: 40,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 56,
                width: 640,
                height: CANVAS_HEIGHT - 56,
                rgb: WHITE,
            },
        ],
        "pricing-tiers" => &[
            Check::Rect {
                x: 11,
                y: 11,
                width: 300,
                height: 28,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 11,
                y: 97,
                width: 300,
                height: 28,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 11,
                y: 183,
                width: 300,
                height: 28,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Pixel {
                x: 10,
                y: 10,
                rgb: [0xb0, 0xbe, 0xc5],
            }, // the first tier's border top-left corner
            Check::Ink {
                x: 0,
                y: 258,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 76,
                width: 640,
                height: 20,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 274,
                width: 640,
                height: CANVAS_HEIGHT - 274,
                rgb: WHITE,
            },
        ],
        "profile-card" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Pixel {
                x: 12,
                y: 28,
                rgb: [0x37, 0x47, 0x4f],
            }, // the card ring's top-left corner
            Check::Ink {
                x: 28,
                y: 44,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 14,
                y: 56,
                width: 268,
                height: 50,
                rgb: [0xec, 0xef, 0xf1],
            },
            Check::Rect {
                x: 0,
                y: 108,
                width: 640,
                height: CANVAS_HEIGHT - 108,
                rgb: WHITE,
            },
        ],
        "search-results" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 8,
                y: 30,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 8,
                y: 90,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 8,
                y: 150,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 8,
                y: 46,
                width: 624,
                height: 16,
                rgb: [0xf1, 0xf3, 0xf4],
            },
            Check::Rect {
                x: 0,
                y: 70,
                width: 640,
                height: 12,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 190,
                width: 640,
                height: CANVAS_HEIGHT - 190,
                rgb: WHITE,
            },
        ],
        "stats-row" => &[
            Check::Ink {
                x: 19,
                y: 19,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 19,
                y: 73,
                width: 64,
                height: 16,
            },
            Check::Ink {
                x: 19,
                y: 127,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 9,
                y: 9,
                width: 220,
                height: 10,
                rgb: [0xf8, 0xf9, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 46,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 154,
                width: 640,
                height: CANVAS_HEIGHT - 154,
                rgb: WHITE,
            },
        ],
        "tabs" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 36,
                rgb: [0x37, 0x47, 0x4f],
            },
            Check::Rect {
                x: 0,
                y: 36,
                width: 640,
                height: 12,
                rgb: WHITE,
            },
            Check::Pixel {
                x: 12,
                y: 48,
                rgb: [0x90, 0xa4, 0xae],
            }, // the panel ring's top-left corner
            Check::Rect {
                x: 13,
                y: 49,
                width: 614,
                height: 40,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 90,
                width: 640,
                height: CANVAS_HEIGHT - 90,
                rgb: WHITE,
            },
        ],
        "blog-index" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Pixel {
                x: 8,
                y: 24,
                rgb: [0xe0, 0xe0, 0xe0],
            }, // the first post ring's top-left corner
            Check::Rect {
                x: 19,
                y: 35,
                width: 602,
                height: 28,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 19,
                y: 117,
                width: 602,
                height: 28,
                rgb: [0xf5, 0xf5, 0xf5],
            },
            Check::Rect {
                x: 0,
                y: 90,
                width: 640,
                height: 16,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 172,
                width: 640,
                height: CANVAS_HEIGHT - 172,
                rgb: WHITE,
            },
        ],
        "cookie-banner" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 14,
                rgb: [0x26, 0x32, 0x38],
            },
            Check::Rect {
                x: 14,
                y: 38,
                width: 112,
                height: 28,
                rgb: [0x4c, 0xaf, 0x50],
            },
            Check::Rect {
                x: 0,
                y: 66,
                width: 640,
                height: 14,
                rgb: [0x26, 0x32, 0x38],
            },
            Check::Ink {
                x: 0,
                y: 80,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 96,
                width: 640,
                height: CANVAS_HEIGHT - 96,
                rgb: WHITE,
            },
        ],
        "error-404" => &[
            Check::Ink {
                x: 24,
                y: 24,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 12,
                y: 40,
                width: 224,
                height: 12,
                rgb: [0xd3, 0x2f, 0x2f],
            },
            Check::Rect {
                x: 12,
                y: 92,
                width: 156,
                height: 32,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 0,
                y: 80,
                width: 640,
                height: 12,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 124,
                width: 640,
                height: CANVAS_HEIGHT - 124,
                rgb: WHITE,
            },
        ],
        "footer-nav" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 16,
                rgb: [0x21, 0x21, 0x21],
            },
            Check::Rect {
                x: 12,
                y: 32,
                width: 616,
                height: 28,
                rgb: [0x42, 0x42, 0x42],
            },
            Check::Rect {
                x: 12,
                y: 68,
                width: 616,
                height: 28,
                rgb: [0x42, 0x42, 0x42],
            },
            Check::Rect {
                x: 0,
                y: 96,
                width: 640,
                height: 16,
                rgb: [0x21, 0x21, 0x21],
            },
            Check::Rect {
                x: 0,
                y: 112,
                width: 640,
                height: CANVAS_HEIGHT - 112,
                rgb: WHITE,
            },
        ],
        "hero-badge" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 18,
                rgb: [0x0d, 0x47, 0xa1],
            },
            Check::Rect {
                x: 18,
                y: 18,
                width: 128,
                height: 24,
                rgb: [0xff, 0xab, 0x00],
            },
            Check::Ink {
                x: 18,
                y: 50,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 0,
                y: 66,
                width: 640,
                height: 18,
                rgb: [0x0d, 0x47, 0xa1],
            },
            Check::Rect {
                x: 0,
                y: 84,
                width: 640,
                height: CANVAS_HEIGHT - 84,
                rgb: WHITE,
            },
        ],
        "pagination" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 4,
                y: 20,
                width: 60,
                height: 28,
                rgb: [0xe3, 0xf2, 0xfd],
            },
            Check::Rect {
                x: 4,
                y: 56,
                width: 60,
                height: 28,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 4,
                y: 92,
                width: 60,
                height: 28,
                rgb: [0xe3, 0xf2, 0xfd],
            },
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: 8,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 120,
                width: 640,
                height: CANVAS_HEIGHT - 120,
                rgb: WHITE,
            },
        ],
        "status-board" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Pixel {
                x: 6,
                y: 22,
                rgb: [0xcf, 0xd8, 0xdc],
            }, // the first row ring's top-left corner
            Check::Rect {
                x: 15,
                y: 31,
                width: 60,
                height: 16,
                rgb: [0x2e, 0x7d, 0x32],
            },
            Check::Rect {
                x: 15,
                y: 93,
                width: 60,
                height: 16,
                rgb: [0x2e, 0x7d, 0x32],
            },
            Check::Rect {
                x: 15,
                y: 155,
                width: 60,
                height: 16,
                rgb: [0xf9, 0xa8, 0x25],
            },
            Check::Rect {
                x: 0,
                y: 72,
                width: 640,
                height: 12,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 196,
                width: 640,
                height: CANVAS_HEIGHT - 196,
                rgb: WHITE,
            },
        ],
        "timeline" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            },
            Check::Rect {
                x: 4,
                y: 20,
                width: 16,
                height: 16,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 4,
                y: 76,
                width: 16,
                height: 16,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 4,
                y: 132,
                width: 16,
                height: 16,
                rgb: [0x1a, 0x73, 0xe8],
            },
            Check::Rect {
                x: 4,
                y: 44,
                width: 632,
                height: 24,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 4,
                y: 100,
                width: 632,
                height: 24,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 4,
                y: 156,
                width: 632,
                height: 24,
                rgb: [0xfa, 0xfa, 0xfa],
            },
            Check::Rect {
                x: 0,
                y: 180,
                width: 640,
                height: CANVAS_HEIGHT - 180,
                rgb: WHITE,
            },
        ],
        // Leg 30 (D45): empty-control boxes — every shape the intrinsic
        // box lands on. Measured from the render (probe, D44): the box is
        // 10 em (160 px) at its pen — after "AAA" at x 24 (the AA fringe
        // of the mapped ink reaches x 25, so the interior Rect starts at
        // 26), synthesized at the origin on the box-only lines, after
        // "BB" at 19.2 (strips snap to 19/178), and at the body level
        // below the three paragraphs (y 48). Each box pins its four ring
        // strips plus the white interior; the mapped inks pin as Ink.
        "empty-controls" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 24,
                height: 16,
            },
            Check::Pixel {
                x: 100,
                y: 0,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 100,
                y: 15,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 24,
                y: 13,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 183,
                y: 8,
                rgb: [0, 0, 0],
            },
            Check::Rect {
                x: 26,
                y: 1,
                width: 157,
                height: 14,
                rgb: WHITE,
            },
            Check::Pixel {
                x: 80,
                y: 16,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 80,
                y: 31,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 0,
                y: 24,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 159,
                y: 24,
                rgb: [0, 0, 0],
            },
            Check::Rect {
                x: 1,
                y: 17,
                width: 158,
                height: 14,
                rgb: WHITE,
            },
            Check::Ink {
                x: 0,
                y: 32,
                width: 18,
                height: 16,
            },
            Check::Pixel {
                x: 100,
                y: 32,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 100,
                y: 47,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 19,
                y: 40,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 178,
                y: 40,
                rgb: [0, 0, 0],
            },
            Check::Rect {
                x: 20,
                y: 33,
                width: 158,
                height: 14,
                rgb: WHITE,
            },
            Check::Pixel {
                x: 80,
                y: 48,
                rgb: [0, 0, 0],
            },
            Check::Pixel {
                x: 80,
                y: 63,
                rgb: [0, 0, 0],
            },
            Check::Rect {
                x: 1,
                y: 49,
                width: 158,
                height: 14,
                rgb: WHITE,
            },
            Check::Rect {
                x: 0,
                y: 64,
                width: 640,
                height: CANVAS_HEIGHT - 64,
                rgb: WHITE,
            },
        ],
        // Leg 31 (batch 5): form surfaces — the D45 intrinsic boxes and
        // the D43 control boxes make form shapes pinnable. Every region
        // below was probe-verified pixel-exact against the render before
        // encoding (the D44 measure-before-derive convention).
        "login-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [144, 164, 174],
            }, // panel top-left border (#90a4ae)
            Check::Pixel {
                x: 281,
                y: 50,
                rgb: [144, 164, 174],
            }, // panel right border
            Check::Rect {
                x: 1,
                y: 1,
                width: 280,
                height: 32,
                rgb: [55, 71, 79],
            }, // head band (#37474f): unmapped title text keeps it uniform
            Check::Ink {
                x: 35,
                y: 43,
                width: 25,
                height: 12,
            }, // user field value "ABC" (AA fringe from x 35)
            Check::Ink {
                x: 35,
                y: 59,
                width: 16,
                height: 12,
            }, // pass field value "AC"
            Check::Ink {
                x: 11,
                y: 75,
                width: 16,
                height: 12,
            }, // submit button "AB" at the body content pen
            Check::Rect {
                x: 1,
                y: 87,
                width: 280,
                height: 14,
                rgb: WHITE,
            }, // body bottom: no stray paint below the button
            Check::Ink {
                x: 0,
                y: 102,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 114,
                width: 640,
                height: CANVAS_HEIGHT - 114,
                rgb: WHITE,
            },
        ],
        "signup-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [189, 189, 189],
            }, // panel top-left border (#bdbdbd)
            Check::Pixel {
                x: 321,
                y: 117,
                rgb: [189, 189, 189],
            }, // panel bottom-right border
            Check::Rect {
                x: 1,
                y: 1,
                width: 320,
                height: 26,
                rgb: WHITE,
            }, // panel top: the unmapped h1 paints nothing
            Check::Ink {
                x: 39,
                y: 27,
                width: 26,
                height: 12,
            }, // email field value "ABC" (after the unmapped label + space)
            Check::Ink {
                x: 35,
                y: 43,
                width: 25,
                height: 12,
            }, // user field value "ABC" (shorter label: pen 1 px left)
            Check::Ink {
                x: 35,
                y: 59,
                width: 25,
                height: 12,
            }, // pass field value "ABC"
            Check::Pixel {
                x: 11,
                y: 75,
                rgb: [0, 0, 0],
            }, // consent checkbox top-left border (D43 box)
            Check::Rect {
                x: 12,
                y: 76,
                width: 13,
                height: 3,
                rgb: WHITE,
            }, // box interior above the check-block: no stray ink
            Check::Pixel {
                x: 18,
                y: 82,
                rgb: [0, 0, 0],
            }, // the check-block interior (checked seed)
            Check::Ink {
                x: 25,
                y: 75,
                width: 8,
                height: 12,
            }, // "Accept terms" leading glyph beside the box
            Check::Ink {
                x: 11,
                y: 91,
                width: 16,
                height: 12,
            }, // submit button "AB"
            Check::Ink {
                x: 0,
                y: 118,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 130,
                width: 640,
                height: CANVAS_HEIGHT - 130,
                rgb: WHITE,
            },
        ],
        "search-form" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 256,
                height: 8,
                rgb: [224, 224, 224],
            }, // strip top padding band (#e0e0e0; the true 8 px — D130 dust-corrected)
            Check::Pixel {
                x: 8,
                y: 8,
                rgb: [0, 0, 0],
            }, // empty-input intrinsic-box ring top-left (D45; D130 — the dust-corrected ring starts at the content top)
            Check::Pixel {
                x: 80,
                y: 8,
                rgb: [0, 0, 0],
            }, // ring top border mid (10 em = 160 px wide)
            Check::Pixel {
                x: 167,
                y: 23,
                rgb: [0, 0, 0],
            }, // ring bottom-right corner
            Check::Rect {
                x: 9,
                y: 9,
                width: 158,
                height: 14,
                rgb: [224, 224, 224],
            }, // ring interior shows the strip behind it: the box paints no fill
            Check::Rect {
                x: 0,
                y: 8,
                width: 8,
                height: 16,
                rgb: [224, 224, 224],
            }, // strip left of the ring (the dust-corrected 16-row span)
            Check::Rect {
                x: 184,
                y: 8,
                width: 72,
                height: 15,
                rgb: [224, 224, 224],
            }, // strip right of the button text
            Check::Rect {
                x: 0,
                y: 24,
                width: 256,
                height: 8,
                rgb: [224, 224, 224],
            }, // strip bottom padding band
            Check::Pixel {
                x: 170,
                y: 12,
                rgb: [0, 0, 0],
            }, // button "A" solid ink over the painted strip
            Check::Ink {
                x: 0,
                y: 32,
                width: 25,
                height: 12,
            }, // below-strip line "ABC"
            Check::Rect {
                x: 0,
                y: 44,
                width: 640,
                height: CANVAS_HEIGHT - 44,
                rgb: WHITE,
            },
        ],
        "newsletter-form" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 344,
                height: 40,
                rgb: [38, 50, 56],
            }, // banner band (#263238): unmapped text keeps it uniform
            Check::Ink {
                x: 0,
                y: 40,
                width: 25,
                height: 12,
            }, // email field value "ABC" on white
            Check::Rect {
                x: 25,
                y: 40,
                width: 8,
                height: 12,
                rgb: WHITE,
            }, // the gap space between value and button (4.8 px advance)
            Check::Ink {
                x: 33,
                y: 40,
                width: 16,
                height: 12,
            }, // subscribe button "AB"
            Check::Rect {
                x: 49,
                y: 40,
                width: 591,
                height: 12,
                rgb: WHITE,
            }, // right of the button: no overflow paint
            Check::Ink {
                x: 0,
                y: 56,
                width: 25,
                height: 12,
            }, // confirmation line "ABC"
            Check::Rect {
                x: 0,
                y: 68,
                width: 640,
                height: CANVAS_HEIGHT - 68,
                rgb: WHITE,
            },
        ],
        "comment-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [188, 170, 164],
            }, // panel top-left border (#bcaaa4)
            Check::Pixel {
                x: 301,
                y: 101,
                rgb: [188, 170, 164],
            }, // panel bottom-right border
            Check::Rect {
                x: 17,
                y: 1,
                width: 284,
                height: 32,
                rgb: [93, 64, 55],
            }, // head band (#5d4037) right of the mapped "C" ink
            Check::Pixel {
                x: 12,
                y: 14,
                rgb: [0, 0, 0],
            }, // "Comments" C ink core over the painted band
            Check::Rect {
                x: 1,
                y: 33,
                width: 300,
                height: 26,
                rgb: WHITE,
            }, // body top: the unmapped label line paints nothing
            Check::Ink {
                x: 11,
                y: 59,
                width: 25,
                height: 12,
            }, // textarea value "ABC"
            Check::Ink {
                x: 11,
                y: 75,
                width: 16,
                height: 12,
            }, // submit button "AB"
            Check::Rect {
                x: 1,
                y: 87,
                width: 300,
                height: 14,
                rgb: WHITE,
            }, // body bottom
            Check::Ink {
                x: 0,
                y: 102,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 114,
                width: 640,
                height: CANVAS_HEIGHT - 114,
                rgb: WHITE,
            },
        ],
        "settings-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [207, 216, 220],
            }, // panel top-left border (#cfd8dc)
            Check::Rect {
                x: 1,
                y: 1,
                width: 280,
                height: 30,
                rgb: WHITE,
            }, // panel top: the unmapped h1 paints nothing
            Check::Rect {
                x: 35,
                y: 31,
                width: 232,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 1 band (#eceff1) right of the checkbox
            Check::Pixel {
                x: 19,
                y: 35,
                rgb: [0, 0, 0],
            }, // checked checkbox top-left border
            Check::Rect {
                x: 20,
                y: 36,
                width: 14,
                height: 3,
                rgb: [236, 239, 241],
            }, // box interior above the check-block
            Check::Pixel {
                x: 26,
                y: 42,
                rgb: [0, 0, 0],
            }, // the check-block interior
            Check::Rect {
                x: 1,
                y: 55,
                width: 280,
                height: 8,
                rgb: WHITE,
            }, // the row margin gap: no margin collapsing (4 + 4)
            Check::Rect {
                x: 41,
                y: 63,
                width: 226,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 2 band right of the B ink + fringe
            Check::Pixel {
                x: 36,
                y: 72,
                rgb: [0, 0, 0],
            }, // "Bluetooth" B ink over the painted row
            Check::Pixel {
                x: 19,
                y: 67,
                rgb: [0, 0, 0],
            }, // unchecked checkbox top-left border
            Check::Rect {
                x: 20,
                y: 68,
                width: 13,
                height: 13,
                rgb: [236, 239, 241],
            }, // unchecked interior: no mark (stops short of the B fringe at x 33)
            Check::Rect {
                x: 35,
                y: 95,
                width: 232,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 3 band right of the checkbox
            Check::Pixel {
                x: 26,
                y: 106,
                rgb: [0, 0, 0],
            }, // row 3 check-block interior (checked)
            Check::Ink {
                x: 11,
                y: 123,
                width: 16,
                height: 12,
            }, // save button "AB"
            Check::Ink {
                x: 0,
                y: 150,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 162,
                width: 640,
                height: CANVAS_HEIGHT - 162,
                rgb: WHITE,
            },
        ],
        "filter-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [206, 147, 216],
            }, // panel top-left border (#ce93d8)
            Check::Rect {
                x: 1,
                y: 1,
                width: 280,
                height: 28,
                rgb: [123, 31, 162],
            }, // head band (#7b1fa2): unmapped title keeps it uniform
            Check::Pixel {
                x: 11,
                y: 39,
                rgb: [0, 0, 0],
            }, // checked radio top-left border
            Check::Rect {
                x: 12,
                y: 40,
                width: 14,
                height: 5,
                rgb: WHITE,
            }, // radio interior above the dot
            Check::Pixel {
                x: 18,
                y: 46,
                rgb: [0, 0, 0],
            }, // the checked dot (inset 3·side/8)
            Check::Rect {
                x: 12,
                y: 49,
                width: 14,
                height: 5,
                rgb: WHITE,
            }, // radio interior below the dot
            Check::Rect {
                x: 12,
                y: 56,
                width: 14,
                height: 14,
                rgb: WHITE,
            }, // unchecked radio interior: no dot
            Check::Pixel {
                x: 26,
                y: 86,
                rgb: [0, 0, 0],
            }, // third radio bottom-right border
            Check::Ink {
                x: 11,
                y: 87,
                width: 25,
                height: 12,
            }, // select's selected option "ABC"
            Check::Ink {
                x: 11,
                y: 103,
                width: 16,
                height: 12,
            }, // apply button "AB"
            Check::Rect {
                x: 1,
                y: 115,
                width: 280,
                height: 14,
                rgb: WHITE,
            }, // body bottom
            Check::Ink {
                x: 0,
                y: 130,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 142,
                width: 640,
                height: CANVAS_HEIGHT - 142,
                rgb: WHITE,
            },
        ],
        "survey-form" => &[
            Check::Pixel {
                x: 0,
                y: 0,
                rgb: [165, 214, 167],
            }, // panel top-left border (#a5d6a7)
            Check::Rect {
                x: 1,
                y: 1,
                width: 340,
                height: 26,
                rgb: WHITE,
            }, // panel top: the unmapped h1 paints nothing
            Check::Pixel {
                x: 11,
                y: 27,
                rgb: [0, 0, 0],
            }, // first rating radio top-left border
            Check::Rect {
                x: 27,
                y: 27,
                width: 3,
                height: 16,
                rgb: WHITE,
            }, // the gap between radios 1 and 2 (explicit values: clean 16 px boxes)
            Check::Rect {
                x: 31,
                y: 28,
                width: 14,
                height: 5,
                rgb: WHITE,
            }, // checked radio interior above the dot
            Check::Pixel {
                x: 37,
                y: 34,
                rgb: [0, 0, 0],
            }, // the checked radio's dot
            Check::Rect {
                x: 31,
                y: 37,
                width: 14,
                height: 5,
                rgb: WHITE,
            }, // checked radio interior below the dot
            Check::Rect {
                x: 50,
                y: 28,
                width: 14,
                height: 14,
                rgb: WHITE,
            }, // unchecked radio interior: no dot
            Check::Pixel {
                x: 102,
                y: 42,
                rgb: [0, 0, 0],
            }, // last rating radio bottom-right border
            Check::Ink {
                x: 11,
                y: 43,
                width: 25,
                height: 12,
            }, // textarea value "ABC"
            Check::Rect {
                x: 11,
                y: 67,
                width: 320,
                height: 28,
                rgb: [46, 125, 50],
            }, // foot band (#2e7d32): unmapped text keeps it uniform
            Check::Ink {
                x: 11,
                y: 95,
                width: 16,
                height: 12,
            }, // submit button "AB"
            Check::Rect {
                x: 1,
                y: 107,
                width: 340,
                height: 14,
                rgb: WHITE,
            }, // panel bottom interior
            Check::Ink {
                x: 0,
                y: 122,
                width: 25,
                height: 12,
            }, // below-panel line "ABC"
            Check::Rect {
                x: 0,
                y: 134,
                width: 640,
                height: CANVAS_HEIGHT - 134,
                rgb: WHITE,
            },
        ],
        // Batch 6 (leg 32): semantic-tag shapes. Every region below was
        // pre-verified pixel-exact against the renders before encoding
        // (the leg-31 Check-semantics verification pass).
        "figure-caption" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 "ABC" over white
            Check::Rect {
                x: 10,
                y: 26,
                width: 96,
                height: 64,
                rgb: [144, 164, 174],
            }, // photo 1 placeholder band (#90a4ae)
            Check::Rect {
                x: 39,
                y: 94,
                width: 179,
                height: 24,
                rgb: [236, 239, 241],
            }, // caption 1 band right of the ink (#eceff1)
            Check::Pixel {
                x: 17,
                y: 104,
                rgb: [0, 0, 0],
            }, // caption 1 "A" core over the band
            Check::Rect {
                x: 10,
                y: 138,
                width: 96,
                height: 64,
                rgb: [144, 164, 174],
            }, // photo 2 placeholder band
            Check::Rect {
                x: 10,
                y: 206,
                width: 208,
                height: 24,
                rgb: [236, 239, 241],
            }, // caption 2 band (unmapped text, uniform)
        ],
        "details-summary" => &[
            Check::Pixel {
                x: 27,
                y: 30,
                rgb: [0, 0, 0],
            }, // summary 1 "A" core over the band
            Check::Rect {
                x: 50,
                y: 18,
                width: 572,
                height: 28,
                rgb: [232, 240, 254],
            }, // summary 1 band right of the ink (#e8f0fe)
            Check::Rect {
                x: 18,
                y: 54,
                width: 604,
                height: 24,
                rgb: [224, 224, 224],
            }, // item 1 (#e0e0e0)
            Check::Rect {
                x: 18,
                y: 86,
                width: 604,
                height: 24,
                rgb: [224, 224, 224],
            }, // item 2
            Check::Rect {
                x: 6,
                y: 110,
                width: 628,
                height: 12,
                rgb: [250, 250, 250],
            }, // details 1 foot padding (#fafafa)
            Check::Rect {
                x: 18,
                y: 146,
                width: 604,
                height: 28,
                rgb: [232, 240, 254],
            }, // summary 2 band (unmapped text, uniform)
            Check::Rect {
                x: 18,
                y: 182,
                width: 604,
                height: 24,
                rgb: [224, 224, 224],
            }, // item 3
            Check::Rect {
                x: 6,
                y: 206,
                width: 628,
                height: 12,
                rgb: [250, 250, 250],
            }, // details 2 foot padding
        ],
        "fieldset-box" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 "ABC" over white
            Check::Rect {
                x: 10,
                y: 26,
                width: 620,
                height: 1,
                rgb: [120, 144, 156],
            }, // fieldset top border (#78909c)
            Check::Pixel {
                x: 10,
                y: 90,
                rgb: [120, 144, 156],
            }, // left border
            Check::Pixel {
                x: 629,
                y: 90,
                rgb: [120, 144, 156],
            }, // right border
            Check::Pixel {
                x: 100,
                y: 143,
                rgb: [120, 144, 156],
            }, // bottom border
            Check::Rect {
                x: 54,
                y: 41,
                width: 561,
                height: 24,
                rgb: [245, 245, 245],
            }, // row 1 right of the ink (#f5f5f5)
            Check::Pixel {
                x: 32,
                y: 50,
                rgb: [0, 0, 0],
            }, // row 1 "A" core over the row
            Check::Rect {
                x: 25,
                y: 73,
                width: 590,
                height: 24,
                rgb: [245, 245, 245],
            }, // row 2 (unmapped text, uniform)
            Check::Rect {
                x: 54,
                y: 105,
                width: 561,
                height: 24,
                rgb: [245, 245, 245],
            }, // row 3 right of the ink
            Check::Pixel {
                x: 32,
                y: 114,
                rgb: [0, 0, 0],
            }, // row 3 "A" core over the row
        ],
        "dialog-box" => &[
            Check::Rect {
                x: 14,
                y: 14,
                width: 280,
                height: 6,
                rgb: [69, 90, 100],
            }, // head band top strip (#455a64)
            Check::Rect {
                x: 45,
                y: 14,
                width: 249,
                height: 28,
                rgb: [69, 90, 100],
            }, // head band right of the ink
            Check::Pixel {
                x: 23,
                y: 26,
                rgb: [0, 0, 0],
            }, // head "A" core over the band
            Check::Rect {
                x: 14,
                y: 42,
                width: 280,
                height: 64,
                rgb: WHITE,
            }, // body unpainted (unmapped text)
            Check::Pixel {
                x: 12,
                y: 60,
                rgb: [69, 90, 100],
            }, // left border
            Check::Pixel {
                x: 295,
                y: 60,
                rgb: [69, 90, 100],
            }, // right border
            Check::Rect {
                x: 12,
                y: 106,
                width: 284,
                height: 2,
                rgb: [69, 90, 100],
            }, // bottom border (2 px)
        ],
        "hgroup-header" => &[
            Check::Rect {
                x: 8,
                y: 8,
                width: 624,
                height: 14,
                rgb: [227, 242, 253],
            }, // hgroup top strip (#e3f2fd)
            Check::Rect {
                x: 8,
                y: 22,
                width: 14,
                height: 28,
                rgb: [227, 242, 253],
            }, // hgroup left of the h1 band
            Check::Rect {
                x: 53,
                y: 22,
                width: 565,
                height: 28,
                rgb: [21, 101, 192],
            }, // h1 band right of the ink (#1565c0)
            Check::Pixel {
                x: 31,
                y: 34,
                rgb: [0, 0, 0],
            }, // h1 "A" core over the band
            Check::Rect {
                x: 8,
                y: 50,
                width: 624,
                height: 38,
                rgb: [227, 242, 253],
            }, // hgroup foot region (subtitle unmapped)
            Check::Ink {
                x: 0,
                y: 96,
                width: 25,
                height: 12,
            }, // trailing paragraph "ABC" over white
        ],
        "ordered-steps" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 "ABC" over white
            Check::Rect {
                x: 6,
                y: 22,
                width: 628,
                height: 10,
                rgb: [255, 243, 224],
            }, // step 1 top strip (#fff3e0)
            Check::Rect {
                x: 16,
                y: 32,
                width: 12,
                height: 12,
                rgb: [239, 108, 0],
            }, // step square 1 (#ef6c00)
            Check::Rect {
                x: 28,
                y: 32,
                width: 606,
                height: 12,
                rgb: [255, 243, 224],
            }, // step 1 right of the square
            Check::Pixel {
                x: 17,
                y: 55,
                rgb: [0, 0, 0],
            }, // label 1 "A" core over the step band
            Check::Rect {
                x: 16,
                y: 96,
                width: 12,
                height: 12,
                rgb: [239, 108, 0],
            }, // step square 2
            Check::Rect {
                x: 6,
                y: 108,
                width: 628,
                height: 30,
                rgb: [255, 243, 224],
            }, // step 2 foot region (label unmapped)
        ],
        "chat-thread" => &[
            Check::Rect {
                x: 6,
                y: 6,
                width: 128,
                height: 4,
                rgb: [200, 230, 201],
            }, // from 1 top strip (#c8e6c9)
            Check::Pixel {
                x: 13,
                y: 15,
                rgb: [0, 0, 0],
            }, // from 1 "A" core over the strip
            Check::Rect {
                x: 6,
                y: 30,
                width: 232,
                height: 6,
                rgb: [232, 245, 233],
            }, // bubble 1 top strip (#e8f5e9)
            Check::Rect {
                x: 37,
                y: 36,
                width: 201,
                height: 22,
                rgb: [232, 245, 233],
            }, // bubble 1 right of the ink
            Check::Pixel {
                x: 15,
                y: 40,
                rgb: [0, 0, 0],
            }, // bubble 1 "A" core over the bubble
            Check::Rect {
                x: 6,
                y: 70,
                width: 128,
                height: 24,
                rgb: [200, 230, 201],
            }, // from 2 strip (unmapped text, uniform)
            Check::Rect {
                x: 6,
                y: 94,
                width: 232,
                height: 6,
                rgb: [215, 236, 216],
            }, // bubble 2 top strip (.alt #d7ecd8)
            Check::Rect {
                x: 37,
                y: 100,
                width: 201,
                height: 22,
                rgb: [215, 236, 216],
            }, // bubble 2 right of the ink
            Check::Pixel {
                x: 15,
                y: 104,
                rgb: [0, 0, 0],
            }, // bubble 2 "A" core over the bubble
        ],
        "address-block" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 "ABC" over white
            Check::Rect {
                x: 10,
                y: 26,
                width: 282,
                height: 1,
                rgb: [176, 190, 197],
            }, // address top border (#b0bec5)
            Check::Rect {
                x: 10,
                y: 119,
                width: 282,
                height: 1,
                rgb: [176, 190, 197],
            }, // address bottom border
            Check::Pixel {
                x: 10,
                y: 70,
                rgb: [176, 190, 197],
            }, // left border
            Check::Pixel {
                x: 291,
                y: 70,
                rgb: [176, 190, 197],
            }, // right border
            Check::Rect {
                x: 11,
                y: 27,
                width: 280,
                height: 38,
                rgb: [250, 250, 250],
            }, // interior above the ink line (#fafafa)
            Check::Rect {
                x: 11,
                y: 77,
                width: 280,
                height: 42,
                rgb: [250, 250, 250],
            }, // interior below the ink line
            Check::Pixel {
                x: 28,
                y: 70,
                rgb: [0, 0, 0],
            }, // line 2 "A" core over the interior
        ],
        "product-card" => &[
            Check::Rect {
                x: 23,
                y: 23,
                width: 200,
                height: 80,
                rgb: [144, 164, 174],
            }, // photo band (#90a4ae)
            Check::Ink {
                x: 24,
                y: 111,
                width: 23,
                height: 12,
            }, // title "ABC" (unmapped words advance past it)
            Check::Rect {
                x: 23,
                y: 133,
                width: 104,
                height: 24,
                rgb: [232, 245, 233],
            }, // price band (#e8f5e9): unmapped text keeps it uniform
            Check::Rect {
                x: 23,
                y: 165,
                width: 72,
                height: 20,
                rgb: [26, 115, 232],
            }, // CTA band (#1a73e8)
            Check::Pixel {
                x: 12,
                y: 12,
                rgb: [176, 190, 197],
            }, // card border top-left (#b0bec5)
            Check::Pixel {
                x: 253,
                y: 195,
                rgb: [176, 190, 197],
            }, // card border bottom-right
        ],
        "product-row" => &[
            Check::Rect {
                x: 8,
                y: 8,
                width: 40,
                height: 40,
                rgb: [255, 204, 128],
            }, // thumb 1 (#ffcc80)
            Check::Ink {
                x: 9,
                y: 54,
                width: 23,
                height: 12,
            }, // name 1 "ABC" (unmapped words advance past it)
            Check::Rect {
                x: 0,
                y: 98,
                width: 300,
                height: 1,
                rgb: [224, 224, 224],
            }, // hr divider (#e0e0e0)
            Check::Rect {
                x: 8,
                y: 107,
                width: 40,
                height: 40,
                rgb: [255, 204, 128],
            }, // thumb 2
            Check::Ink {
                x: 9,
                y: 153,
                width: 23,
                height: 12,
            }, // name 2 "ABC"
        ],
        "cart-line" => &[
            Check::Rect {
                x: 8,
                y: 8,
                width: 32,
                height: 32,
                rgb: [179, 157, 219],
            }, // thumb 1 (#b39ddb)
            Check::Ink {
                x: 9,
                y: 46,
                width: 23,
                height: 12,
            }, // name 1 "ABC"
            Check::Rect {
                x: 0,
                y: 90,
                width: 300,
                height: 1,
                rgb: [238, 238, 238],
            }, // hr divider (#eeeeee)
            Check::Rect {
                x: 8,
                y: 99,
                width: 32,
                height: 32,
                rgb: [179, 157, 219],
            }, // thumb 2
            Check::Ink {
                x: 9,
                y: 137,
                width: 23,
                height: 12,
            }, // name 2 "ABC"
        ],
        "cart-summary" => &[
            Check::Ink {
                x: 13,
                y: 12,
                width: 23,
                height: 12,
            }, // head "ABC summary"
            Check::Rect {
                x: 12,
                y: 32,
                width: 240,
                height: 24,
                rgb: WHITE,
            }, // line 1: unmapped text paints nothing
            Check::Rect {
                x: 12,
                y: 56,
                width: 240,
                height: 1,
                rgb: [224, 224, 224],
            }, // hr 1 (#e0e0e0)
            Check::Rect {
                x: 12,
                y: 57,
                width: 240,
                height: 24,
                rgb: WHITE,
            }, // line 2: unmapped text paints nothing
            Check::Rect {
                x: 12,
                y: 81,
                width: 240,
                height: 1,
                rgb: [224, 224, 224],
            }, // hr 2
            Check::Rect {
                x: 12,
                y: 88,
                width: 240,
                height: 28,
                rgb: [232, 245, 233],
            }, // total band (#e8f5e9): unmapped text keeps it uniform
        ],
        "order-confirmed" => &[
            Check::Ink {
                x: 1,
                y: 0,
                width: 23,
                height: 12,
            }, // h1 "ABC order"
            Check::Pixel {
                x: 0,
                y: 24,
                rgb: [46, 125, 50],
            }, // band border top-left (#2e7d32)
            Check::Pixel {
                x: 297,
                y: 57,
                rgb: [46, 125, 50],
            }, // band border bottom-right
            Check::Rect {
                x: 1,
                y: 25,
                width: 296,
                height: 32,
                rgb: [232, 245, 233],
            }, // band interior (#e8f5e9): unmapped text keeps it uniform
            Check::Rect {
                x: 0,
                y: 66,
                width: 168,
                height: 24,
                rgb: [255, 248, 225],
            }, // num band (#fff8e1): unmapped digits
        ],
        "shipping-options" => &[
            Check::Pixel {
                x: 12,
                y: 12,
                rgb: [189, 189, 189],
            }, // panel border top-left (#bdbdbd)
            Check::Pixel {
                x: 313,
                y: 105,
                rgb: [189, 189, 189],
            }, // panel border bottom-right
            Check::Pixel {
                x: 23,
                y: 23,
                rgb: [0, 0, 0],
            }, // radio 1 box top-left corner (D43)
            Check::Pixel {
                x: 38,
                y: 38,
                rgb: [0, 0, 0],
            }, // radio 1 box bottom-right corner
            Check::Pixel {
                x: 30,
                y: 30,
                rgb: [0, 0, 0],
            }, // radio 1 checked dot (inset 6, 4x4)
            Check::Pixel {
                x: 26,
                y: 26,
                rgb: WHITE,
            }, // radio 1 interior: no stray ink
            Check::Pixel {
                x: 23,
                y: 39,
                rgb: [0, 0, 0],
            }, // radio 2 box top-left corner
            Check::Pixel {
                x: 38,
                y: 54,
                rgb: [0, 0, 0],
            }, // radio 2 box bottom-right corner
            Check::Pixel {
                x: 26,
                y: 44,
                rgb: WHITE,
            }, // radio 2 interior: unchecked, no dot
            Check::Pixel {
                x: 23,
                y: 55,
                rgb: [0, 0, 0],
            }, // radio 3 box top-left corner
            Check::Pixel {
                x: 38,
                y: 70,
                rgb: [0, 0, 0],
            }, // radio 3 box bottom-right corner
            Check::Pixel {
                x: 26,
                y: 60,
                rgb: WHITE,
            }, // radio 3 interior: unchecked, no dot
            Check::Ink {
                x: 39,
                y: 23,
                width: 23,
                height: 12,
            }, // label 1 "ABC" (pen 38: the radio run owns the gap space)
        ],
        "promo-strip" => &[
            Check::Rect {
                x: 12,
                y: 12,
                width: 384,
                height: 40,
                rgb: [55, 71, 79],
            }, // strip band (#37474f): unmapped text keeps it uniform
            Check::Pixel {
                x: 0,
                y: 72,
                rgb: [255, 179, 0],
            }, // code border top-left (#ffb300)
            Check::Pixel {
                x: 105,
                y: 97,
                rgb: [255, 179, 0],
            }, // code border bottom-right
            Check::Rect {
                x: 1,
                y: 73,
                width: 104,
                height: 24,
                rgb: WHITE,
            }, // code interior: unmapped digits paint nothing
            Check::Ink {
                x: 1,
                y: 106,
                width: 23,
                height: 12,
            }, // fine print "ABC ..."
        ],
        "review-card" => &[
            Check::Pixel {
                x: 12,
                y: 12,
                rgb: [224, 224, 224],
            }, // card border top-left (#e0e0e0)
            Check::Pixel {
                x: 333,
                y: 87,
                rgb: [224, 224, 224],
            }, // card border bottom-right
            Check::Ink {
                x: 24,
                y: 23,
                width: 23,
                height: 12,
            }, // name "ABC reviewer"
            Check::Rect {
                x: 23,
                y: 47,
                width: 80,
                height: 8,
                rgb: [255, 193, 7],
            }, // stars band (#ffc107): empty fixed-size band
            Check::Rect {
                x: 23,
                y: 61,
                width: 300,
                height: 16,
                rgb: WHITE,
            }, // body line: unmapped text paints nothing
        ],
        "video-player" => &[
            Check::Rect {
                x: 12,
                y: 12,
                width: 320,
                height: 74,
                rgb: [33, 33, 33],
            }, // player band above the play button
            Check::Rect {
                x: 86,
                y: 86,
                width: 32,
                height: 32,
                rgb: [250, 250, 250],
            }, // play band: nested fixed band at the parent margin offset
            Check::Rect {
                x: 12,
                y: 118,
                width: 320,
                height: 74,
                rgb: [33, 33, 33],
            }, // player band below the play button
            Check::Ink {
                x: 0,
                y: 212,
                width: 25,
                height: 12,
            }, // title ABC ink (gap = player mb 12 + title mt 8)
            Check::Rect {
                x: 0,
                y: 192,
                width: 640,
                height: 20,
                rgb: [255, 255, 255],
            }, // white gap between player and title
        ],
        "image-gallery" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 8,
                y: 24,
                width: 120,
                height: 80,
                rgb: [144, 164, 174],
            }, // photo 1 band
            Check::Rect {
                x: 0,
                y: 104,
                width: 640,
                height: 44,
                rgb: [255, 255, 255],
            }, // caption 1 gap: unmapped text paints nothing
            Check::Rect {
                x: 8,
                y: 148,
                width: 120,
                height: 80,
                rgb: [144, 164, 174],
            }, // photo 2 band
            Check::Rect {
                x: 0,
                y: 228,
                width: 640,
                height: 40,
                rgb: [255, 255, 255],
            }, // caption 2 gap
        ],
        "avatar-list" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Ink {
                x: 4,
                y: 20,
                width: 8,
                height: 12,
            }, // glyph 1 ink over the band
            Check::Rect {
                x: 12,
                y: 20,
                width: 16,
                height: 24,
                rgb: [121, 134, 203],
            }, // band 1 right of the glyph ink
            Check::Pixel {
                x: 7,
                y: 21,
                rgb: [0, 0, 0],
            }, // glyph core over the band
            Check::Rect {
                x: 0,
                y: 44,
                width: 640,
                height: 32,
                rgb: [255, 255, 255],
            }, // name gap: unmapped text
            Check::Ink {
                x: 4,
                y: 76,
                width: 8,
                height: 12,
            }, // glyph 2 ink over the band
            Check::Rect {
                x: 12,
                y: 76,
                width: 16,
                height: 24,
                rgb: [121, 134, 203],
            }, // band 2 right of the glyph ink
        ],
        "kbd-shortcuts" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Pixel {
                x: 4,
                y: 20,
                rgb: [158, 158, 158],
            }, // keycap 1 top border
            Check::Pixel {
                x: 4,
                y: 30,
                rgb: [158, 158, 158],
            }, // keycap 1 left border
            Check::Pixel {
                x: 45,
                y: 30,
                rgb: [158, 158, 158],
            }, // keycap 1 right border
            Check::Rect {
                x: 5,
                y: 21,
                width: 40,
                height: 24,
                rgb: [250, 250, 250],
            }, // keycap 1 interior: unmapped key text keeps it uniform
            Check::Pixel {
                x: 20,
                y: 45,
                rgb: [158, 158, 158],
            }, // keycap 1 bottom border
            Check::Rect {
                x: 0,
                y: 46,
                width: 640,
                height: 32,
                rgb: [255, 255, 255],
            }, // desc gap: unmapped text
            Check::Rect {
                x: 5,
                y: 79,
                width: 40,
                height: 24,
                rgb: [250, 250, 250],
            }, // keycap 2 interior
        ],
        "badge-row" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 29,
                y: 20,
                width: 47,
                height: 20,
                rgb: [96, 125, 139],
            }, // badge 1 right of the mapped ink
            Check::Pixel {
                x: 7,
                y: 21,
                rgb: [0, 0, 0],
            }, // badge 1 glyph core over the band
            Check::Rect {
                x: 4,
                y: 48,
                width: 72,
                height: 20,
                rgb: [229, 57, 53],
            }, // badge 2 (.hot override, source order)
            Check::Rect {
                x: 4,
                y: 76,
                width: 72,
                height: 20,
                rgb: [67, 160, 71],
            }, // badge 3 (.new override)
        ],
        "loading-skeleton" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 6,
                y: 22,
                width: 384,
                height: 16,
                rgb: [238, 238, 238],
            }, // 60% band: 384 of 640
            Check::Rect {
                x: 6,
                y: 50,
                width: 256,
                height: 16,
                rgb: [238, 238, 238],
            }, // 40% band: 256 of 640
            Check::Rect {
                x: 6,
                y: 78,
                width: 512,
                height: 16,
                rgb: [238, 238, 238],
            }, // 80% band: 512 of 640
            Check::Rect {
                x: 0,
                y: 38,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // gap 1-2: mb 6 + mt 6
            Check::Rect {
                x: 0,
                y: 94,
                width: 640,
                height: 20,
                rgb: [255, 255, 255],
            }, // below band 3
        ],
        "code-diff" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 12,
                width: 640,
                height: 28,
                rgb: [255, 255, 255],
            }, // ctx line gap: unmapped code, no background
            Check::Rect {
                x: 0,
                y: 40,
                width: 640,
                height: 24,
                rgb: [232, 245, 233],
            }, // add band 1: auto width fills the canvas
            Check::Rect {
                x: 0,
                y: 64,
                width: 640,
                height: 24,
                rgb: [255, 235, 238],
            }, // del band
            Check::Rect {
                x: 0,
                y: 88,
                width: 640,
                height: 24,
                rgb: [232, 245, 233],
            }, // add band 2
            Check::Rect {
                x: 0,
                y: 112,
                width: 640,
                height: 20,
                rgb: [255, 255, 255],
            }, // below the diff
        ],
        "notification-stack" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Pixel {
                x: 6,
                y: 22,
                rgb: [176, 190, 197],
            }, // toast 1 top border
            Check::Ink {
                x: 15,
                y: 31,
                width: 25,
                height: 12,
            }, // title ABC ink over the interior
            Check::Rect {
                x: 7,
                y: 23,
                width: 296,
                height: 8,
                rgb: [236, 239, 241],
            }, // interior above the title ink
            Check::Rect {
                x: 7,
                y: 43,
                width: 296,
                height: 32,
                rgb: [236, 239, 241],
            }, // interior below the title ink
            Check::Pixel {
                x: 18,
                y: 32,
                rgb: [0, 0, 0],
            }, // title glyph core over the interior
            Check::Pixel {
                x: 6,
                y: 50,
                rgb: [176, 190, 197],
            }, // toast 1 left border
            Check::Pixel {
                x: 303,
                y: 50,
                rgb: [176, 190, 197],
            }, // toast 1 right border
            Check::Pixel {
                x: 100,
                y: 75,
                rgb: [176, 190, 197],
            }, // toast 1 bottom border
            Check::Rect {
                x: 7,
                y: 89,
                width: 296,
                height: 52,
                rgb: [236, 239, 241],
            }, // toast 2 interior: fully unmapped, uniform
            Check::Pixel {
                x: 100,
                y: 141,
                rgb: [176, 190, 197],
            }, // toast 2 bottom border
        ],
        "calendar-week" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 20,
                width: 200,
                height: 12,
                rgb: [176, 190, 197],
            }, // day 1 band (#b0bec5)
            Check::Rect {
                x: 0,
                y: 60,
                width: 200,
                height: 12,
                rgb: [38, 166, 154],
            }, // .today override band (#26a69a)
            Check::Rect {
                x: 0,
                y: 80,
                width: 200,
                height: 12,
                rgb: [255, 204, 128],
            }, // .weekend override band, sat (#ffcc80)
            Check::Rect {
                x: 0,
                y: 100,
                width: 200,
                height: 12,
                rgb: [255, 204, 128],
            }, // .weekend override band, sun
            Check::Rect {
                x: 0,
                y: 112,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail: nothing paints below the last day band
        ],
        "chart-bars" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 20,
                width: 480,
                height: 14,
                rgb: [66, 165, 245],
            }, // 75% bar: 480 of 640
            Check::Rect {
                x: 0,
                y: 42,
                width: 320,
                height: 14,
                rgb: [66, 165, 245],
            }, // 50% bar: 320 of 640
            Check::Rect {
                x: 0,
                y: 64,
                width: 160,
                height: 14,
                rgb: [66, 165, 245],
            }, // 25% bar: 160 of 640
            Check::Rect {
                x: 0,
                y: 86,
                width: 384,
                height: 14,
                rgb: [239, 83, 80],
            }, // 60% accent bar (#ef5350): 384 of 640
            Check::Rect {
                x: 0,
                y: 100,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail: nothing paints below the last bar
        ],
        "file-list" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Pixel {
                x: 0,
                y: 20,
                rgb: [144, 164, 174],
            }, // row 1 top border
            Check::Rect {
                x: 7,
                y: 27,
                width: 160,
                height: 10,
                rgb: [207, 216, 220],
            }, // name band 1 at the border+padding offset (1+6)
            Check::Pixel {
                x: 0,
                y: 43,
                rgb: [144, 164, 174],
            }, // row 1 bottom border
            Check::Rect {
                x: 0,
                y: 44,
                width: 640,
                height: 8,
                rgb: [255, 255, 255],
            }, // row gap: mb 4 + mt 4, unmapped names paint nothing
            Check::Rect {
                x: 7,
                y: 59,
                width: 160,
                height: 10,
                rgb: [207, 216, 220],
            }, // name band 2
            Check::Pixel {
                x: 639,
                y: 65,
                rgb: [144, 164, 174],
            }, // row 2 right border
        ],
        "kanban-column" => &[
            Check::Ink {
                x: 9,
                y: 8,
                width: 23,
                height: 12,
            }, // h1 ABC ink over the dark band (pen 8 = h1 padding)
            Check::Pixel {
                x: 10,
                y: 9,
                rgb: [0, 0, 0],
            }, // glyph core over the band
            Check::Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
                rgb: [69, 90, 100],
            }, // h1 band left of the ink
            Check::Pixel {
                x: 100,
                y: 46,
                rgb: [176, 190, 197],
            }, // card 1 top border
            Check::Rect {
                x: 9,
                y: 55,
                width: 240,
                height: 8,
                rgb: [120, 144, 156],
            }, // title band 1 at the border+padding offset (1+8)
            Check::Pixel {
                x: 100,
                y: 93,
                rgb: [176, 190, 197],
            }, // card 1 bottom border
            Check::Rect {
                x: 1,
                y: 63,
                width: 256,
                height: 30,
                rgb: [255, 255, 255],
            }, // card 1 interior below the title: unmapped task text
            Check::Pixel {
                x: 100,
                y: 106,
                rgb: [176, 190, 197],
            }, // card 2 top border
            Check::Rect {
                x: 9,
                y: 115,
                width: 240,
                height: 8,
                rgb: [120, 144, 156],
            }, // title band 2
        ],
        "release-notes" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 22,
                width: 120,
                height: 16,
                rgb: [126, 87, 194],
            }, // version band 1 (#7e57c2)
            Check::Rect {
                x: 0,
                y: 38,
                width: 640,
                height: 22,
                rgb: [255, 255, 255],
            }, // gap 6 (ver mb) + note line 16: unmapped text
            Check::Rect {
                x: 0,
                y: 66,
                width: 120,
                height: 16,
                rgb: [0, 200, 83],
            }, // .latest override band (#00c853)
            Check::Rect {
                x: 0,
                y: 82,
                width: 640,
                height: 22,
                rgb: [255, 255, 255],
            }, // gap 6 (ver mb) + note line 16
        ],
        "sitemap" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 24,
                width: 140,
                height: 14,
                rgb: [84, 110, 122],
            }, // heading band 1 (#546e7a)
            Check::Rect {
                x: 0,
                y: 38,
                width: 640,
                height: 22,
                rgb: [255, 255, 255],
            }, // gap 6 (head mb 4 + link mt 2) + link line: unmapped
            Check::Rect {
                x: 0,
                y: 110,
                width: 140,
                height: 14,
                rgb: [84, 110, 122],
            }, // heading band 2
            Check::Rect {
                x: 0,
                y: 124,
                width: 640,
                height: 22,
                rgb: [255, 255, 255],
            }, // gap 6 + link line
        ],
        "toc" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Pixel {
                x: 100,
                y: 16,
                rgb: [207, 216, 220],
            }, // panel top border
            Check::Rect {
                x: 9,
                y: 25,
                width: 200,
                height: 12,
                rgb: [55, 71, 79],
            }, // panel head band (#37474f) at the border+padding offset
            Check::Pixel {
                x: 0,
                y: 70,
                rgb: [207, 216, 220],
            }, // panel left border
            Check::Rect {
                x: 9,
                y: 49,
                width: 200,
                height: 10,
                rgb: [236, 239, 241],
            }, // item band 1 (#eceff1)
            Check::Rect {
                x: 9,
                y: 67,
                width: 200,
                height: 10,
                rgb: [236, 239, 241],
            }, // item band 2
            Check::Pixel {
                x: 217,
                y: 125,
                rgb: [207, 216, 220],
            }, // panel bottom border
            Check::Pixel {
                x: 217,
                y: 70,
                rgb: [207, 216, 220],
            }, // panel right border
        ],
        "toolbar" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 12,
                rgb: [55, 71, 79],
            }, // bar above btn 1 (full width, padding 8)
            Check::Rect {
                x: 12,
                y: 28,
                width: 64,
                height: 16,
                rgb: [120, 144, 156],
            }, // btn 1 at the bar padding + btn margin offset (8+4)
            Check::Rect {
                x: 0,
                y: 44,
                width: 640,
                height: 8,
                rgb: [55, 71, 79],
            }, // bar between the btns (btn mb 4 + mt 4)
            Check::Rect {
                x: 12,
                y: 52,
                width: 64,
                height: 16,
                rgb: [120, 144, 156],
            }, // btn 2
            Check::Rect {
                x: 0,
                y: 68,
                width: 640,
                height: 12,
                rgb: [55, 71, 79],
            }, // bar below btn 2 (padding 8)
            Check::Rect {
                x: 0,
                y: 80,
                width: 640,
                height: 26,
                rgb: [255, 255, 255],
            }, // doc gap (bar mb 10) + unmapped doc line + tail
        ],
        "author-bio" => &[
            Check::Ink {
                x: 11,
                y: 59,
                width: 25,
                height: 12,
            }, // h3 ABC ink at the content pen
            Check::Pixel {
                x: 14,
                y: 64,
                rgb: [0, 0, 0],
            }, // glyph core
            Check::Rect {
                x: 11,
                y: 11,
                width: 40,
                height: 40,
                rgb: [144, 164, 174],
            }, // avatar band (#90a4ae)
            Check::Rect {
                x: 11,
                y: 51,
                width: 320,
                height: 8,
                rgb: [255, 255, 255],
            }, // avatar mb-8 gap (white)
            Check::Rect {
                x: 11,
                y: 75,
                width: 320,
                height: 8,
                rgb: [236, 239, 241],
            }, // role band (#eceff1)
            Check::Pixel {
                x: 100,
                y: 0,
                rgb: [207, 216, 220],
            }, // panel top border
            Check::Pixel {
                x: 0,
                y: 50,
                rgb: [207, 216, 220],
            }, // panel left border
            Check::Pixel {
                x: 100,
                y: 115,
                rgb: [207, 216, 220],
            }, // panel bottom border
            Check::Rect {
                x: 0,
                y: 116,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "media-object" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 160,
                height: 90,
                rgb: [176, 190, 197],
            }, // thumb band (#b0bec5)
            Check::Rect {
                x: 0,
                y: 90,
                width: 640,
                height: 8,
                rgb: [255, 255, 255],
            }, // thumb mb-8 gap
            Check::Ink {
                x: 0,
                y: 98,
                width: 25,
                height: 12,
            }, // h2 ABC ink
            Check::Pixel {
                x: 2,
                y: 100,
                rgb: [0, 0, 0],
            }, // glyph core
            Check::Rect {
                x: 0,
                y: 114,
                width: 640,
                height: 16,
                rgb: [255, 255, 255],
            }, // p1 line (unmapped, no paint)
            Check::Rect {
                x: 0,
                y: 130,
                width: 640,
                height: 16,
                rgb: [255, 255, 255],
            }, // p2 line
            Check::Rect {
                x: 0,
                y: 146,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "cta-panel" => &[
            Check::Ink {
                x: 13,
                y: 13,
                width: 25,
                height: 12,
            }, // h2 ABC ink at the content pen
            Check::Pixel {
                x: 16,
                y: 18,
                rgb: [0, 0, 0],
            }, // h2 glyph core
            Check::Rect {
                x: 200,
                y: 30,
                width: 200,
                height: 12,
                rgb: [255, 255, 255],
            }, // p1 line right of the ink
            Check::Ink {
                x: 13,
                y: 45,
                width: 25,
                height: 12,
            }, // button ABC ink
            Check::Pixel {
                x: 16,
                y: 50,
                rgb: [0, 0, 0],
            }, // button glyph core
            Check::Pixel {
                x: 0,
                y: 30,
                rgb: [26, 115, 232],
            }, // panel left border (#1a73e8)
            Check::Pixel {
                x: 100,
                y: 73,
                rgb: [26, 115, 232],
            }, // panel bottom border
            Check::Rect {
                x: 0,
                y: 74,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "load-more-list" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // h1 ABC ink
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 1 (#eceff1)
            Check::Rect {
                x: 0,
                y: 40,
                width: 640,
                height: 6,
                rgb: [255, 255, 255],
            }, // row 1 mb-6 gap
            Check::Rect {
                x: 0,
                y: 46,
                width: 640,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 2
            Check::Rect {
                x: 0,
                y: 76,
                width: 640,
                height: 24,
                rgb: [236, 239, 241],
            }, // row 3
            Check::Rect {
                x: 0,
                y: 100,
                width: 640,
                height: 6,
                rgb: [255, 255, 255],
            }, // row 3 mb-6 gap
            Check::Rect {
                x: 0,
                y: 106,
                width: 120,
                height: 20,
                rgb: [26, 115, 232],
            }, // more band (#1a73e8)
            Check::Rect {
                x: 0,
                y: 126,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "glossary" => &[
            Check::Ink {
                x: 4,
                y: 4,
                width: 25,
                height: 12,
            }, // dt1 ABC ink over the dark band
            Check::Pixel {
                x: 6,
                y: 8,
                rgb: [0, 0, 0],
            }, // glyph core over #37474f
            Check::Rect {
                x: 100,
                y: 0,
                width: 540,
                height: 24,
                rgb: [55, 71, 79],
            }, // dt1 band right of the ink
            Check::Rect {
                x: 0,
                y: 24,
                width: 640,
                height: 24,
                rgb: [255, 255, 255],
            }, // dd1 line (unmapped)
            Check::Rect {
                x: 100,
                y: 48,
                width: 540,
                height: 24,
                rgb: [55, 71, 79],
            }, // dt2 band
            Check::Rect {
                x: 100,
                y: 96,
                width: 540,
                height: 24,
                rgb: [55, 71, 79],
            }, // dt3 band
            Check::Rect {
                x: 0,
                y: 120,
                width: 640,
                height: 24,
                rgb: [255, 255, 255],
            }, // dd3 line
            Check::Rect {
                x: 0,
                y: 144,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "empty-state" => &[
            Check::Rect {
                x: 17,
                y: 17,
                width: 32,
                height: 32,
                rgb: [224, 224, 224],
            }, // icon band (#e0e0e0)
            Check::Rect {
                x: 17,
                y: 49,
                width: 300,
                height: 10,
                rgb: [255, 255, 255],
            }, // icon mb-10 gap
            Check::Ink {
                x: 17,
                y: 59,
                width: 25,
                height: 12,
            }, // h2 ABC ink at the content pen
            Check::Pixel {
                x: 20,
                y: 64,
                rgb: [0, 0, 0],
            }, // glyph core
            Check::Pixel {
                x: 0,
                y: 50,
                rgb: [189, 189, 189],
            }, // panel left border (#bdbdbd)
            Check::Pixel {
                x: 100,
                y: 123,
                rgb: [189, 189, 189],
            }, // panel bottom border
            Check::Rect {
                x: 0,
                y: 124,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "checklist" => &[
            Check::Pixel {
                x: 8,
                y: 0,
                rgb: [0, 0, 0],
            }, // box 1 top border
            Check::Pixel {
                x: 8,
                y: 8,
                rgb: [0, 0, 0],
            }, // box 1 checked mark
            Check::Pixel {
                x: 8,
                y: 15,
                rgb: [0, 0, 0],
            }, // box 1 bottom border
            Check::Ink {
                x: 16,
                y: 0,
                width: 24,
                height: 12,
            }, // label 1 ABC ink (right of the box)
            Check::Pixel {
                x: 8,
                y: 24,
                rgb: [0, 0, 0],
            }, // box 2 checked mark
            Check::Pixel {
                x: 0,
                y: 40,
                rgb: [0, 0, 0],
            }, // box 3 left border (unchecked)
            Check::Rect {
                x: 1,
                y: 33,
                width: 13,
                height: 14,
                rgb: [255, 255, 255],
            }, // box 3 interior (no mark; clear of the fringe at x 14)
            Check::Ink {
                x: 16,
                y: 32,
                width: 24,
                height: 12,
            }, // label 3 ABC ink
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "zebra-rows" => &[
            Check::Rect {
                x: 0,
                y: 0,
                width: 640,
                height: 28,
                rgb: [245, 245, 245],
            }, // odd row 1 (#f5f5f5)
            Check::Rect {
                x: 0,
                y: 28,
                width: 640,
                height: 28,
                rgb: [255, 255, 255],
            }, // even row 1 (no paint)
            Check::Rect {
                x: 0,
                y: 56,
                width: 640,
                height: 28,
                rgb: [245, 245, 245],
            }, // odd row 2
            Check::Rect {
                x: 0,
                y: 84,
                width: 640,
                height: 28,
                rgb: [255, 255, 255],
            }, // even row 2
            Check::Rect {
                x: 0,
                y: 112,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "nested-panel" => &[
            Check::Pixel {
                x: 160,
                y: 0,
                rgb: [120, 144, 156],
            }, // outer top border (#78909c)
            Check::Pixel {
                x: 160,
                y: 51,
                rgb: [120, 144, 156],
            }, // outer bottom border
            Check::Pixel {
                x: 0,
                y: 25,
                rgb: [120, 144, 156],
            }, // outer left border
            Check::Pixel {
                x: 321,
                y: 25,
                rgb: [120, 144, 156],
            }, // outer right border
            Check::Pixel {
                x: 120,
                y: 11,
                rgb: [38, 166, 154],
            }, // inner top border (#26a69a) at the border+padding offset
            Check::Pixel {
                x: 120,
                y: 40,
                rgb: [38, 166, 154],
            }, // inner bottom border
            Check::Pixel {
                x: 11,
                y: 25,
                rgb: [38, 166, 154],
            }, // inner left border
            Check::Pixel {
                x: 228,
                y: 25,
                rgb: [38, 166, 154],
            }, // inner right border
            Check::Rect {
                x: 20,
                y: 20,
                width: 150,
                height: 12,
                rgb: [236, 239, 241],
            }, // band at inner border 1 + padding 8
            Check::Rect {
                x: 240,
                y: 20,
                width: 60,
                height: 12,
                rgb: [255, 255, 255],
            }, // outer interior gap right of the band
            Check::Rect {
                x: 0,
                y: 52,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "empty-panel" => &[
            Check::Pixel {
                x: 100,
                y: 0,
                rgb: [141, 110, 99],
            }, // top border (#8d6e63)
            Check::Pixel {
                x: 100,
                y: 61,
                rgb: [141, 110, 99],
            }, // bottom border
            Check::Pixel {
                x: 0,
                y: 30,
                rgb: [141, 110, 99],
            }, // left border
            Check::Pixel {
                x: 201,
                y: 30,
                rgb: [141, 110, 99],
            }, // right border
            Check::Rect {
                x: 10,
                y: 10,
                width: 40,
                height: 40,
                rgb: [255, 255, 255],
            }, // uniform interior (no children)
            Check::Rect {
                x: 0,
                y: 62,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "padded-percent" => &[
            Check::Pixel {
                x: 160,
                y: 0,
                rgb: [144, 164, 174],
            }, // ring top (#90a4ae)
            Check::Pixel {
                x: 160,
                y: 55,
                rgb: [144, 164, 174],
            }, // ring bottom
            Check::Pixel {
                x: 0,
                y: 25,
                rgb: [144, 164, 174],
            }, // ring left
            Check::Pixel {
                x: 321,
                y: 25,
                rgb: [144, 164, 174],
            }, // ring right
            Check::Rect {
                x: 11,
                y: 11,
                width: 150,
                height: 14,
                rgb: [26, 115, 232],
            }, // 50% of the 300 px content width (padding not subtracted)
            Check::Rect {
                x: 11,
                y: 31,
                width: 75,
                height: 14,
                rgb: [52, 168, 83],
            }, // 25% of the content width
            Check::Rect {
                x: 161,
                y: 11,
                width: 149,
                height: 14,
                rgb: [255, 255, 255],
            }, // content right of the half band
            Check::Rect {
                x: 11,
                y: 25,
                width: 150,
                height: 6,
                rgb: [255, 255, 255],
            }, // 6 px gap (mt 6)
            Check::Rect {
                x: 0,
                y: 56,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "button-pair" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 16,
                height: 12,
            }, // button 1 "AB" ink at pen 0
            Check::Pixel {
                x: 3,
                y: 1,
                rgb: [0, 0, 0],
            }, // button 1 A core
            Check::Ink {
                x: 22,
                y: 0,
                width: 16,
                height: 12,
            }, // button 2 ink at pen 22.4
            Check::Pixel {
                x: 25,
                y: 1,
                rgb: [0, 0, 0],
            }, // button 2 A core
            Check::Rect {
                x: 16,
                y: 0,
                width: 6,
                height: 12,
                rgb: [255, 255, 255],
            }, // the kept 4.8 px space gap (17.6 + 4.8 = 22.4)
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 16,
                rgb: [255, 255, 255],
            }, // trailing p line (unmapped text)
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "password-input" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // label "ABC" ink at pen 0
            Check::Pixel {
                x: 3,
                y: 1,
                rgb: [0, 0, 0],
            }, // label A core
            Check::Ink {
                x: 33,
                y: 0,
                width: 16,
                height: 12,
            }, // password value ink at pen 33.6 (no masking)
            Check::Pixel {
                x: 36,
                y: 1,
                rgb: [0, 0, 0],
            }, // value A core
            Check::Rect {
                x: 25,
                y: 0,
                width: 8,
                height: 12,
                rgb: [255, 255, 255],
            }, // kept space gap (28.8 + 4.8 = 33.6)
            Check::Rect {
                x: 0,
                y: 16,
                width: 640,
                height: 16,
                rgb: [255, 255, 255],
            }, // trailing p line (unmapped text)
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "footer-dark-ink" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 25,
                height: 12,
            }, // p line "ABC" ink
            Check::Pixel {
                x: 3,
                y: 1,
                rgb: [0, 0, 0],
            }, // p A core
            Check::Pixel {
                x: 11,
                y: 25,
                rgb: [0, 0, 0],
            }, // footer A core over #212121 (sixth dark surface)
            Check::Rect {
                x: 34,
                y: 24,
                width: 66,
                height: 12,
                rgb: [33, 33, 33],
            }, // band strip right of the cores
            Check::Rect {
                x: 100,
                y: 16,
                width: 540,
                height: 32,
                rgb: [33, 33, 33],
            }, // band right of the ink (AA fringe blends with it)
            Check::Pixel {
                x: 2,
                y: 40,
                rgb: [33, 33, 33],
            }, // band bottom padding row
            Check::Rect {
                x: 0,
                y: 48,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // trailing p (unmapped text)
        ],
        "text-wrap-ink" => &[
            Check::Ink {
                x: 0,
                y: 0,
                width: 92,
                height: 12,
            }, // line 1 ink (three "ABC" groups)
            Check::Pixel {
                x: 3,
                y: 1,
                rgb: [0, 0, 0],
            }, // line 1 A core
            Check::Ink {
                x: 0,
                y: 16,
                width: 92,
                height: 12,
            }, // line 2 ink (three groups — 96 px of advance fits 120)
            Check::Pixel {
                x: 3,
                y: 17,
                rgb: [0, 0, 0],
            }, // line 2 A core
            Check::Rect {
                x: 92,
                y: 0,
                width: 60,
                height: 12,
                rgb: [255, 255, 255],
            }, // right of line 1 ink
            Check::Rect {
                x: 92,
                y: 16,
                width: 60,
                height: 12,
                rgb: [255, 255, 255],
            }, // right of line 2 ink
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "span-highlight" => &[
            Check::Ink {
                x: 8,
                y: 8,
                width: 25,
                height: 12,
            }, // "ABC" ink at content pen 8
            Check::Pixel {
                x: 11,
                y: 9,
                rgb: [0, 0, 0],
            }, // A core over #ffe082
            Check::Rect {
                x: 37,
                y: 8,
                width: 20,
                height: 12,
                rgb: [255, 224, 130],
            }, // span region: the inline background does not paint (D39)
            Check::Rect {
                x: 100,
                y: 0,
                width: 540,
                height: 32,
                rgb: [255, 224, 130],
            }, // band right of the ink
            Check::Pixel {
                x: 2,
                y: 2,
                rgb: [255, 224, 130],
            }, // band top padding row
            Check::Rect {
                x: 0,
                y: 32,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "heading-scale" => &[
            Check::Rect {
                x: 100,
                y: 0,
                width: 540,
                height: 24,
                rgb: [227, 242, 253],
            }, // 24 px font-size band (em height 1.0 x font-size)
            Check::Ink {
                x: 0,
                y: 2,
                width: 37,
                height: 17,
            }, // 24 px ink rows
            Check::Pixel {
                x: 5,
                y: 10,
                rgb: [0, 0, 0],
            }, // 24 px A core (12.0 px advance)
            Check::Rect {
                x: 100,
                y: 24,
                width: 540,
                height: 20,
                rgb: [232, 245, 233],
            }, // 20 px font-size band
            Check::Ink {
                x: 0,
                y: 26,
                width: 32,
                height: 14,
            }, // 20 px ink rows
            Check::Pixel {
                x: 4,
                y: 32,
                rgb: [0, 0, 0],
            }, // 20 px A core (10.0 px advance)
            Check::Rect {
                x: 100,
                y: 44,
                width: 540,
                height: 16,
                rgb: [255, 243, 224],
            }, // 16 px font-size band (#fff3e0)
            Check::Ink {
                x: 0,
                y: 44,
                width: 25,
                height: 12,
            }, // 16 px ink rows (fringe 204,194,179 — batch-8 repeat)
            Check::Pixel {
                x: 3,
                y: 45,
                rgb: [0, 0, 0],
            }, // 16 px A core (8.0 px advance)
            Check::Ink {
                x: 0,
                y: 60,
                width: 25,
                height: 12,
            }, // p line ink
            Check::Pixel {
                x: 3,
                y: 61,
                rgb: [0, 0, 0],
            }, // p A core
            Check::Rect {
                x: 0,
                y: 76,
                width: 640,
                height: 12,
                rgb: [255, 255, 255],
            }, // tail white
        ],
        "data-table" => &[
            // The table border ring: 1 px #37474f strips over the
            // 402x96 border box (margin 20, content width 400 + 2).
            Check::Rect {
                x: 20,
                y: 20,
                width: 402,
                height: 1,
                rgb: [55, 71, 79],
            }, // top strip
            Check::Rect {
                x: 20,
                y: 115,
                width: 402,
                height: 1,
                rgb: [55, 71, 79],
            }, // bottom strip
            Check::Rect {
                x: 20,
                y: 21,
                width: 1,
                height: 94,
                rgb: [55, 71, 79],
            }, // left strip
            Check::Rect {
                x: 421,
                y: 21,
                width: 1,
                height: 94,
                rgb: [55, 71, 79],
            }, // right strip
            // th cell 1 (unmapped "100"): the uniform dark band — border
            // color == background color, so the whole cell is clean.
            Check::Rect {
                x: 222,
                y: 38,
                width: 198,
                height: 24,
                rgb: [55, 71, 79],
            },
            // th cell 0: the white "ABC" core over #37474f (the batch-9
            // dark-surface fact on a seventh surface; the AA fringe
            // blends at 95,107,114 / 62,78,85 — the band Rects stay
            // clear of the ink).
            Check::Pixel {
                x: 29,
                y: 48,
                rgb: [255, 255, 255],
            }, // A core
            Check::Pixel {
                x: 46,
                y: 48,
                rgb: [255, 255, 255],
            }, // C core
            Check::Rect {
                x: 60,
                y: 38,
                width: 160,
                height: 24,
                rgb: [55, 71, 79],
            }, // the band right of the ink
            // td row 1: the #90a4ae ring over the white interior (the
            // unmapped "123" paints nothing).
            Check::Rect {
                x: 21,
                y: 63,
                width: 200,
                height: 1,
                rgb: [144, 164, 174],
            }, // cell 0 top border
            Check::Rect {
                x: 222,
                y: 64,
                width: 198,
                height: 24,
                rgb: [255, 255, 255],
            }, // cell 1 white interior
            // td cell 0: the black "ABC" ink (core over white).
            Check::Ink {
                x: 24,
                y: 66,
                width: 30,
                height: 16,
            },
            Check::Pixel {
                x: 28,
                y: 74,
                rgb: [0, 0, 0],
            }, // A core
            // Row 2 cell 1: the second mapped ink cell.
            Check::Ink {
                x: 224,
                y: 92,
                width: 30,
                height: 16,
            },
            // The caption's black "ABC" ink over white (above the rows).
            Check::Ink {
                x: 21,
                y: 21,
                width: 26,
                height: 12,
            },
        ],
        _ => &[],
    }
}

/// The baseline canvas check: the decoded render must be the D24 gate
/// canvas ([`CANVAS_WIDTH`] x [`CANVAS_HEIGHT`]). Returns `Some(message)`
/// on mismatch, `None` when the size is right.
#[must_use]
pub fn canvas_error(image: &Image) -> Option<String> {
    if image.width() == CANVAS_WIDTH && image.height() == CANVAS_HEIGHT {
        None
    } else {
        Some(format!(
            "render is {}x{}, expected the {}x{} gate canvas",
            image.width(),
            image.height(),
            CANVAS_WIDTH,
            CANVAS_HEIGHT
        ))
    }
}

/// Evaluates `checks` against `image`, returning one human-readable
/// failure message per failed check (empty = every check passed).
/// Coordinates outside the image fail closed with a message rather than
/// being skipped.
#[must_use]
pub fn evaluate(image: &Image, checks: &[Check]) -> Vec<String> {
    checks
        .iter()
        .filter_map(|check| evaluate_one(image, check))
        .collect()
}

/// Evaluates one check: `None` on pass, `Some(message)` on failure.
fn evaluate_one(image: &Image, check: &Check) -> Option<String> {
    match *check {
        Check::Pixel { x, y, rgb } => match image.pixel(x, y) {
            None => Some(format!("pixel check out of bounds: ({x}, {y})")),
            Some(rgba) => mismatch(&rgba, rgb)
                .map(|got| format!("pixel ({x}, {y}): expected {}, got {got}", hex(rgb))),
        },
        Check::Rect {
            x,
            y,
            width,
            height,
            rgb,
        } => {
            let bounds = format!("({x}, {y}, {width}, {height})");
            let Some((right, bottom)) = in_bounds(image, x, y, width, height) else {
                return Some(format!("rect check out of bounds: {bounds}"));
            };
            for py in y..bottom {
                for px in x..right {
                    let rgba = image.pixel(px, py).expect("rect bounds were checked");
                    if let Some(got) = mismatch(&rgba, rgb) {
                        return Some(format!(
                            "rect {bounds}: pixel ({px}, {py}): expected {}, got {got}",
                            hex(rgb)
                        ));
                    }
                }
            }
            None
        }
        Check::Ink {
            x,
            y,
            width,
            height,
        } => {
            let bounds = format!("({x}, {y}, {width}, {height})");
            let Some((right, bottom)) = in_bounds(image, x, y, width, height) else {
                return Some(format!("ink check out of bounds: {bounds}"));
            };
            for py in y..bottom {
                for px in x..right {
                    let rgba = image.pixel(px, py).expect("rect bounds were checked");
                    if rgba != white_quad() {
                        return None;
                    }
                }
            }
            Some(format!("ink check: no non-white pixel in rect {bounds}"))
        }
    }
}

/// The (right, bottom) exclusive edges when `(x, y, width, height)` fits
/// inside `image` (checked arithmetic — overflow fails closed), else
/// `None`.
fn in_bounds(image: &Image, x: u32, y: u32, width: u32, height: u32) -> Option<(u32, u32)> {
    let right = x.checked_add(width)?;
    let bottom = y.checked_add(height)?;
    if right > image.width() || bottom > image.height() {
        None
    } else {
        Some((right, bottom))
    }
}

/// Compares one rendered pixel against an expected opaque RGB: `None`
/// when it matches, `Some(human-readable mismatch)` when it does not
/// (different color or non-opaque alpha).
fn mismatch(rgba: &[u8; 4], expected: [u8; 3]) -> Option<String> {
    if rgba[3] != 255 {
        return Some(format!("not opaque (alpha {})", rgba[3]));
    }
    if rgba[0] == expected[0] && rgba[1] == expected[1] && rgba[2] == expected[2] {
        return None;
    }
    Some(hex([rgba[0], rgba[1], rgba[2]]))
}

/// The white canvas quad ([`WHITE`] with opaque alpha).
fn white_quad() -> [u8; 4] {
    [WHITE[0], WHITE[1], WHITE[2], 255]
}

/// Formats an RGB triple as `#rrggbb` for failure messages.
fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opaque red pixel quad.
    fn red() -> [u8; 4] {
        [255, 0, 0, 255]
    }

    /// Opaque white pixel quad.
    fn white() -> [u8; 4] {
        [255, 255, 255, 255]
    }

    /// `count` copies of `pixel` as flat RGBA8 bytes.
    fn tile(pixel: &[u8; 4], count: usize) -> Vec<u8> {
        pixel.iter().copied().cycle().take(count * 4).collect()
    }

    /// A 4x2 image: row 0 is all red, row 1 is all white.
    fn two_row() -> Image {
        let mut rgba = Vec::new();
        for _ in 0..4 {
            rgba.extend_from_slice(&red());
        }
        for _ in 0..4 {
            rgba.extend_from_slice(&white());
        }
        Image::from_raw(4, 2, rgba).expect("test image must be valid")
    }

    /// An all-white 4x2 image.
    fn blank() -> Image {
        let rgba = tile(&white(), 8);
        Image::from_raw(4, 2, rgba).expect("test image must be valid")
    }

    #[test]
    fn should_pass_the_pixel_check_when_the_color_matches() {
        let failures = evaluate(
            &two_row(),
            &[Check::Pixel {
                x: 2,
                y: 0,
                rgb: [255, 0, 0],
            }],
        );
        assert!(failures.is_empty(), "got {failures:?}");
    }

    #[test]
    fn should_fail_the_pixel_check_when_the_color_differs() {
        let failures = evaluate(
            &two_row(),
            &[Check::Pixel {
                x: 2,
                y: 1,
                rgb: [255, 0, 0],
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(failures[0].contains("(2, 1)"), "got {:?}", failures[0]);
    }

    #[test]
    fn should_fail_the_pixel_check_when_the_pixel_is_not_opaque() {
        // Alpha below 255 fails the opaque-RGB contract even when RGB matches.
        let rgba = tile(&[255, 0, 0, 128], 8);
        let image = Image::from_raw(4, 2, rgba).expect("test image must be valid");
        let failures = evaluate(
            &image,
            &[Check::Pixel {
                x: 0,
                y: 0,
                rgb: [255, 0, 0],
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
    }

    #[test]
    fn should_fail_the_pixel_check_out_of_bounds() {
        let failures = evaluate(
            &two_row(),
            &[Check::Pixel {
                x: 9,
                y: 0,
                rgb: [255, 0, 0],
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(
            failures[0].contains("out of bounds"),
            "got {:?}",
            failures[0]
        );
    }

    #[test]
    fn should_pass_the_rect_check_when_the_region_is_uniform() {
        let failures = evaluate(
            &two_row(),
            &[Check::Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 1,
                rgb: [255, 0, 0],
            }],
        );
        assert!(failures.is_empty(), "got {failures:?}");
    }

    #[test]
    fn should_fail_the_rect_check_when_one_pixel_differs() {
        // Row 0 is red except the last pixel, which is white.
        let mut rgba = Vec::new();
        for _ in 0..3 {
            rgba.extend_from_slice(&red());
        }
        rgba.extend_from_slice(&white());
        for _ in 0..4 {
            rgba.extend_from_slice(&white());
        }
        let image = Image::from_raw(4, 2, rgba).expect("test image must be valid");
        let failures = evaluate(
            &image,
            &[Check::Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 1,
                rgb: [255, 0, 0],
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        // The first mismatching pixel is named with its coordinates.
        assert!(failures[0].contains("(3, 0)"), "got {:?}", failures[0]);
    }

    #[test]
    fn should_fail_the_rect_check_out_of_bounds() {
        let failures = evaluate(
            &two_row(),
            &[Check::Rect {
                x: 2,
                y: 0,
                width: 4,
                height: 1,
                rgb: [255, 0, 0],
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(
            failures[0].contains("out of bounds"),
            "got {:?}",
            failures[0]
        );
    }

    #[test]
    fn should_pass_the_ink_check_when_any_pixel_is_non_white() {
        let failures = evaluate(
            &two_row(),
            &[Check::Ink {
                x: 1,
                y: 0,
                width: 2,
                height: 1,
            }],
        );
        assert!(failures.is_empty(), "got {failures:?}");
    }

    #[test]
    fn should_fail_the_ink_check_when_the_region_is_blank() {
        let failures = evaluate(
            &blank(),
            &[Check::Ink {
                x: 0,
                y: 0,
                width: 4,
                height: 2,
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(
            failures[0].contains("no non-white"),
            "got {:?}",
            failures[0]
        );
    }

    #[test]
    fn should_fail_the_ink_check_out_of_bounds() {
        let failures = evaluate(
            &two_row(),
            &[Check::Ink {
                x: 0,
                y: 1,
                width: 2,
                height: 2,
            }],
        );
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(
            failures[0].contains("out of bounds"),
            "got {:?}",
            failures[0]
        );
    }

    #[test]
    fn should_report_every_failure_not_only_the_first() {
        let failures = evaluate(
            &two_row(),
            &[
                Check::Pixel {
                    x: 0,
                    y: 1,
                    rgb: [255, 0, 0],
                },
                Check::Ink {
                    x: 0,
                    y: 1,
                    width: 1,
                    height: 1,
                },
            ],
        );
        assert_eq!(failures.len(), 2, "got {failures:?}");
    }

    #[test]
    fn should_pass_an_empty_check_list() {
        assert!(evaluate(&two_row(), &[]).is_empty());
    }

    #[test]
    fn should_accept_the_d24_canvas_size() {
        let rgba = tile(&white(), (CANVAS_WIDTH * CANVAS_HEIGHT) as usize);
        let image = Image::from_raw(CANVAS_WIDTH, CANVAS_HEIGHT, rgba).expect("valid");
        assert_eq!(canvas_error(&image), None);
    }

    #[test]
    fn should_reject_a_wrong_canvas_size() {
        let rgba = tile(&white(), 4 * 4);
        let image = Image::from_raw(4, 4, rgba).expect("valid");
        assert!(
            canvas_error(&image).is_some(),
            "a 4x4 render is not the gate canvas"
        );
    }

    #[test]
    fn should_commit_expectations_for_every_fixture() {
        // Every fixture in fixtures/site-smoke carries an expectation
        // table entry (the suite is fixture-aware; silent gaps hide
        // regressions). Keep in sync when fixtures are added.
        for id in [
            "address-block",
            "article",
            "author-bio",
            "avatar-list",
            "badge-row",
            "banner",
            "basic",
            "blog-index",
            "blockquote",
            "breadcrumbs",
            "button-pair",
            "calendar-week",
            "cards",
            "cart-line",
            "cart-summary",
            "chart-bars",
            "chat-thread",
            "checklist",
            "code-block",
            "code-diff",
            "comment-form",
            "contact-block",
            "cookie-banner",
            "cta-panel",
            "data-table",
            "details-summary",
            "dialog-box",
            "divider",
            "empty",
            "empty-controls",
            "empty-panel",
            "empty-state",
            "error-404",
            "faq",
            "fieldset-box",
            "figure-caption",
            "file-list",
            "filter-form",
            "footer",
            "footer-dark-ink",
            "footer-nav",
            "form",
            "glossary",
            "hero",
            "hero-badge",
            "heading-scale",
            "hgroup-header",
            "image",
            "image-gallery",
            "kbd-shortcuts",
            "kanban-column",
            "layout-flex",
            "links",
            "list-group",
            "lists",
            "load-more-list",
            "loading-skeleton",
            "login-form",
            "media-object",
            "nav-menu",
            "nested",
            "nested-panel",
            "newsletter-form",
            "notice",
            "notification-stack",
            "order-confirmed",
            "ordered-steps",
            "padded-percent",
            "pagination",
            "password-input",
            "pricing-tiers",
            "product-card",
            "product-row",
            "profile-card",
            "progress",
            "promo-strip",
            "release-notes",
            "review-card",
            "search-form",
            "search-results",
            "settings-form",
            "shipping-options",
            "sidebar",
            "signup-form",
            "sitemap",
            "span-highlight",
            "stats-row",
            "status-board",
            "styles",
            "survey-form",
            "swatches",
            "table",
            "tabs",
            "text-rtl",
            "text-wrap-ink",
            "timeline",
            "toc",
            "toolbar",
            "typography",
            "video-player",
            "zebra-rows",
        ] {
            assert!(
                !checks_for(id).is_empty(),
                "fixture {id} has no content checks"
            );
        }
    }

    #[test]
    fn should_return_no_checks_for_an_unknown_fixture() {
        assert!(checks_for("does-not-exist").is_empty());
    }
}
