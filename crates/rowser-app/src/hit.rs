//! Hit-testing over the laid-out tree and the focus state machine the
//! windowed click path drives (leg 21). D39 (docs/decisions.md) gave every
//! [`LaidRun`] an interaction identity and absolute hit fragments; this
//! module is the consumer: a window click maps onto document coordinates,
//! [`hit_test`] finds the innermost run whose fragment contains the point,
//! and [`FocusState`] turns that into focus (a clicked link focuses; any
//! other click blurs). Link *navigation* waits for the net stack — focus is
//! the observable effect of a click in v0.
//!
//! Pure by design: no winit types leak in (the window layer maps events
//! onto these), so the whole interaction core is unit-testable without a
//! display.
//!
//! v0 limits (recorded refinements): focusable means a link target — an
//! `<a>` run whose identity carries an `href` (D39) — or a form control
//! (`input`/`select`/`textarea`/`button`, leg 23). Hit-testing resolves the
//! innermost run, and v0 identity propagation replaces an ancestor identity
//! inside nested inline elements, so text nested inside a link
//! (`<a href><b>x</b></a>`) carries the inner element's identity and is not
//! a link target. The editable value/caret state and keyboard input for
//! controls land with form interaction (a later leg); this leg makes the
//! controls focusable.

use rowser_layout::{LaidBox, LaidChild, LaidRun, LayoutResult, RectF};

/// A structural path to a laid-out run (D39 geometry): child indices from
/// the root box down to the inline group, then the segment index within
/// the group, then the run index within the segment. Example: `[0, 1, 0]`
/// is the root's child 0 (a block box) → its child 1 (an inline group) →
/// segment 0 → run 0. The path is the run's identity for focus: stable
/// for the built page and across re-layouts (the tree structure is
/// edit-invariant, D42).
pub(crate) type RunPath = Vec<usize>;

/// One hit-test result: the run under the point and how to reach it.
pub(crate) struct Hit<'a> {
    /// The innermost laid-out run whose fragment contains the point.
    pub run: &'a LaidRun,
    /// The run's structural path from the root (see [`RunPath`]).
    pub path: RunPath,
}

/// Hit-tests `result` at document coordinates `(x, y)` (absolute px,
/// screen y-down — the same space as the D39 fragments): the innermost
/// run whose fragment contains the point, or `None` when no fragment
/// covers it (whitespace gaps extend no fragment, D39, so a click in a
/// joining space misses).
#[must_use = "the hit target is the point of the call"]
pub(crate) fn hit_test(result: &LayoutResult, x: f32, y: f32) -> Option<Hit<'_>> {
    let mut prefix = Vec::new();
    walk(&result.root, &mut prefix, x, y)
}

/// Returns the run at the structural path `path` — the inverse of the path
/// a [`Hit`] carries (leg 24: the focus/edit paths name runs the same way
/// hit-testing finds them). `None` when the path does not name a run (an
/// unknown child, a segment/run index out of range, or a path that does
/// not end exactly `[segment, run]` at an inline group).
#[must_use = "the named run is the point of the call"]
pub(crate) fn run_at<'a>(result: &'a LayoutResult, path: &[usize]) -> Option<&'a LaidRun> {
    let mut laid = &result.root;
    let mut rest = path;
    while let Some((&index, tail)) = rest.split_first() {
        match laid.children.get(index)? {
            LaidChild::Block(block) => {
                laid = block;
                rest = tail;
            }
            LaidChild::Inline(inline) => {
                let [segment, run] = tail else {
                    return None;
                };
                return inline.segments.get(*segment)?.runs.get(*run);
            }
        }
    }
    None // The path ran out at a box: a box is never a run.
}

/// Maps a window position (physical px, window top-left origin — winit's
/// [`CursorMoved`] space) onto document coordinates: the chrome band
/// occupies the window's top rows (D156 — the windowed path wires the
/// production band height; the test helpers and the headless shapes ride a
/// zero band), the page is rasterized at `canvas` px and stretched over
/// the window rows below the band (D26 v0 semantics), and the viewport is
/// scrolled `scroll_y` px down the document (D37). Returns `None` for a
/// degenerate surface (no extent to divide by), for a window point inside
/// the band (chrome — no document mapping), and for a degenerate page
/// region (the surface height at or below the band).
#[must_use = "the mapped point is the point of the call"]
pub(crate) fn window_to_document(
    win_x: f64,
    win_y: f64,
    surface: (u32, u32),
    scroll_y: f32,
    canvas: (u32, u32),
    band_height: u32,
) -> Option<(f32, f32)> {
    let (surface_w, surface_h) = (surface.0 as f64, surface.1 as f64);
    if surface_w <= 0.0 || surface_h <= 0.0 {
        return None;
    }
    // The chrome band occupies the window's top rows (D156): a window
    // point inside the band has no document mapping.
    if win_y < band_height as f64 {
        return None;
    }
    // The page region: the window rows below the band map onto the canvas
    // (the band shrinks the region the canvas stretches over).
    let page_region_h = surface_h - band_height as f64;
    if page_region_h <= 0.0 {
        return None;
    }
    // The raster is stretched to the page region (D26 v0): window px scale
    // onto canvas px, then the scroll offset shifts into document space.
    let x = (win_x * canvas.0 as f64 / surface_w) as f32;
    let y = ((win_y - band_height as f64) * canvas.1 as f64 / page_region_h) as f32 + scroll_y;
    Some((x, y))
}

/// The focus state of the presented page: which run is focused (a
/// [`RunPath`]) or nothing. Driven by clicks: a hit on a focusable run
/// focuses it, any other click blurs. Focus survives scrolling — the focus
/// ring paints in document coordinates and translates with the display
/// list (D37).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct FocusState {
    focused: Option<RunPath>,
}

impl FocusState {
    /// Creates the state with nothing focused.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The focused run's path, if any.
    pub(crate) fn focused(&self) -> Option<&RunPath> {
        self.focused.as_ref()
    }

    /// Applies one click: focus the hit run when it is focusable (a link
    /// target), clear focus on any other click (a miss or a non-focusable
    /// run). Returns whether the focus changed — the window layer only
    /// re-presents on a change.
    pub(crate) fn click(&mut self, hit: Option<&Hit<'_>>) -> bool {
        let next = hit.and_then(|hit| is_focusable(hit.run).then(|| hit.path.clone()));
        let changed = next != self.focused;
        self.focused = next;
        changed
    }
}

/// Whether a run is focusable in v0: a link target — an `<a>` run whose
/// identity carries an `href` (D39: an anchor without `href` is not a link
/// target) — or a form control (leg 23: an `input`/`select`/`textarea`/
/// `button` run, whose value text is the control's D39 geometry).
fn is_focusable(run: &LaidRun) -> bool {
    run.identity
        .as_ref()
        .is_some_and(|id| (id.tag == "a" && id.href.is_some()) || is_control_tag(&id.tag))
}

/// Whether `tag` is a form control tag (leg 23). Mirrors the layout box
/// tree's `is_control` (a control is a single focusable run over its value).
fn is_control_tag(tag: &str) -> bool {
    matches!(tag, "input" | "select" | "textarea" | "button")
}

/// The radio group siblings of the run at `exclude` (leg 25): every radio
/// input run whose identity carries the same `name`, excluding `exclude`
/// itself — the group a check spreads over when a radio toggles (the
/// radio-group semantics live in the app's toggle state, D42's hybrid).
/// Each entry carries the sibling's path and its identity's seed
/// checkedness (the toggle state seeds from it). A nameless radio groups
/// with nothing: callers pass the clicked radio's `name` (or "" — which
/// matches no named radio).
#[must_use = "the sibling list is the point of the call"]
pub(crate) fn radio_siblings(
    result: &LayoutResult,
    exclude: &[usize],
    name: &str,
) -> Vec<(RunPath, bool)> {
    let mut out = Vec::new();
    let mut prefix = Vec::new();
    collect_radio_siblings(&result.root, &mut prefix, exclude, name, &mut out);
    out
}

/// Recursive half of [`radio_siblings`]: walks the kept tree building run
/// paths (the [`hit_test`] walk's shape) and collects the same-name radio
/// runs, excluding `exclude`.
fn collect_radio_siblings(
    laid: &LaidBox,
    prefix: &mut Vec<usize>,
    exclude: &[usize],
    name: &str,
    out: &mut Vec<(RunPath, bool)>,
) {
    for (index, child) in laid.children.iter().enumerate() {
        match child {
            LaidChild::Block(block) => {
                prefix.push(index);
                collect_radio_siblings(block, prefix, exclude, name, out);
                prefix.pop();
            }
            LaidChild::Inline(inline) => {
                for (segment, segment_laid) in inline.segments.iter().enumerate() {
                    for (run, laid_run) in segment_laid.runs.iter().enumerate() {
                        let Some(identity) = laid_run.identity.as_ref() else {
                            continue;
                        };
                        if identity.tag != "input"
                            || identity.input_type.as_deref() != Some("radio")
                            || identity.name.as_deref() != Some(name)
                        {
                            continue;
                        }
                        prefix.push(index);
                        prefix.push(segment);
                        prefix.push(run);
                        if prefix != exclude {
                            out.push((prefix.clone(), identity.checked));
                        }
                        prefix.pop();
                        prefix.pop();
                        prefix.pop();
                    }
                }
            }
        }
    }
}

/// Whether the point `(x, y)` lies inside `rect` (half-open on the right
/// and bottom edges: `[x, x + width) x [y, y + height)`).
fn contains(rect: &RectF, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// Walks the laid-out tree for the innermost run hit at `(x, y)`, building
/// the run's [`RunPath`] in `prefix` (internal, D39 geometry).
fn walk<'a>(laid: &'a LaidBox, prefix: &mut Vec<usize>, x: f32, y: f32) -> Option<Hit<'a>> {
    for (index, child) in laid.children.iter().enumerate() {
        match child {
            LaidChild::Block(block) => {
                // Descend into the block with its child index on the path.
                prefix.push(index);
                if let Some(hit) = walk(block, prefix, x, y) {
                    return Some(hit);
                }
                prefix.pop();
            }
            LaidChild::Inline(inline) => {
                // Inline groups hold only runs: the path is [child, seg,
                // run] and the runs' fragments are disjoint (D39), so the
                // first covering fragment is the hit.
                for (segment, laid_segment) in inline.segments.iter().enumerate() {
                    for (run, laid_run) in laid_segment.runs.iter().enumerate() {
                        if laid_run.fragments.iter().any(|f| contains(f, x, y)) {
                            prefix.push(index);
                            prefix.push(segment);
                            prefix.push(run);
                            return Some(Hit {
                                run: laid_run,
                                path: prefix.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowser_layout::{RunIdentity, TextContext, layout_html};

    /// The committed deterministic fixture font (D28 test-font policy).
    const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/rowser-test.ttf");
    /// The production font seam (D28's hermetic policy).
    const TEXT: TextContext<'_> = TextContext {
        font_data: FONT,
        face_index: 0,
    };

    /// Lays out `html` at the app's fixed viewport width (640 px).
    fn layout(html: &str) -> LayoutResult {
        layout_html(html, 640.0, &TEXT).expect("the fixture font is valid; layout must not fail")
    }

    // The fixture font at 16 px em (k = 0.016): advances A = 8.0, B = 9.6,
    // space = 4.8 px; ascent = 12.8 px; em height = 16.0 px; line height
    // = 16.0 px (ascent 800 + descent 200 + gap 0 over upem 1000). A run
    // of "AB" at the content origin therefore has the fragment
    // (0, 0, 17.6, 16.0) — D39's attribution and content-area rules.

    #[test]
    fn should_hit_a_link_run_inside_its_fragment() {
        // body > a: the inline group is the root's child 0, segment 0,
        // run 0; the fragment is (0, 0, 17.6, 16.0).
        let result = layout("<body><a href=\"basic.html\">AB</a></body>");
        let hit = hit_test(&result, 8.0, 8.0).expect("a point inside the fragment must hit");
        assert_eq!(hit.path, vec![0, 0, 0], "root child 0, segment 0, run 0");
        assert_eq!(hit.run.text, "AB");
        assert_eq!(
            hit.run.identity,
            Some(RunIdentity {
                tag: "a".to_owned(),
                index: 1,
                href: Some("basic.html".to_owned()),
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the anchor carries its identity (D39)"
        );
    }

    #[test]
    fn should_miss_outside_every_fragment() {
        let result = layout("<body><a href=\"basic.html\">AB</a></body>");
        assert!(
            hit_test(&result, 20.0, 8.0).is_none(),
            "past the fragment's right edge (17.6)"
        );
        assert!(
            hit_test(&result, 8.0, 17.0).is_none(),
            "below the content area (height 16.0)"
        );
        assert!(
            hit_test(&result, 8.0, -1.0).is_none(),
            "above the content area"
        );
    }

    #[test]
    fn should_name_the_run_at_a_path_and_refuse_invalid_ones() {
        // div > p > inline > segment 0 > run 0 (the nested-block shape).
        let result = layout("<body><div><p>AB</p></div></body>");
        let run = run_at(&result, &[0, 0, 0, 0, 0]).expect("the path names the run");
        assert_eq!(run.text, "AB");
        assert!(run_at(&result, &[7]).is_none(), "no such child");
        assert!(
            run_at(&result, &[0, 0, 0]).is_none(),
            "ends at the inline group, not a run"
        );
        assert!(
            run_at(&result, &[]).is_none(),
            "the root box is never a run"
        );
    }

    #[test]
    fn should_not_hit_the_whitespace_gap_between_runs() {
        // "AB " run: fragment [0, 17.6); the gap space (pen 17.6..22.4)
        // extends no fragment (D39); the span's "AB": fragment
        // [22.4, 40). The div is the root's child 0 (block), the inline
        // group its child 0.
        let result = layout("<body><div>AB <span>AB</span></div></body>");
        assert!(
            hit_test(&result, 20.0, 8.0).is_none(),
            "the whitespace gap is not hit"
        );
        let first = hit_test(&result, 5.0, 8.0).expect("inside the first run");
        assert_eq!(
            first.path,
            vec![0, 0, 0, 0],
            "div > inline > segment 0 > run 0"
        );
        let second = hit_test(&result, 25.0, 8.0).expect("inside the span's run");
        assert_eq!(
            second.path,
            vec![0, 0, 0, 1],
            "div > inline > segment 0 > run 1"
        );
        assert_eq!(
            second.run.identity.as_ref().map(|id| id.tag.as_str()),
            Some("span"),
            "the span carries its tag identity"
        );
    }

    #[test]
    fn should_hit_the_second_fragment_of_a_wrapped_run() {
        // Width 40 px: "AB " + the span's first "AB" fit line 1 (17.6 +
        // 4.8 + 17.6 = 40.0, pinned by the D39 layout test); the span's
        // second "AB" takes line 2 — its fragment sits at y 16..32 (the
        // second line's content area).
        let result = layout(
            "<body><style>div { width: 40px }</style>\
             <div>AB <span>AB AB</span></div></body>",
        );
        let hit = hit_test(&result, 5.0, 20.0).expect("the line-2 fragment must hit");
        assert_eq!(
            hit.path,
            vec![0, 0, 0, 1],
            "the span's run, touched on line 2"
        );
        assert_eq!(hit.run.fragments.len(), 2, "one fragment per line (D39)");
    }

    #[test]
    fn should_hit_through_nested_block_children() {
        // body > div (block) > p (block) > inline group: the path carries
        // every block level.
        let result = layout("<body><div><p>AB</p></div></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("inside the nested paragraph");
        assert_eq!(
            hit.path,
            vec![0, 0, 0, 0, 0],
            "div > p > inline > segment 0 > run 0"
        );
    }

    #[test]
    fn should_map_window_coordinates_to_document_coordinates() {
        // The surface stretches the 640x360 canvas: 1280x720 doubles it.
        assert_eq!(
            window_to_document(64.0, 36.0, (1280, 720), 0.0, (640, 360), 0),
            Some((32.0, 18.0))
        );
        // A non-integer scale: 1000x360 surface over a 640x360 canvas.
        assert_eq!(
            window_to_document(500.0, 0.0, (1000, 360), 0.0, (640, 360), 0),
            Some((320.0, 0.0))
        );
        // The scroll offset shifts the y mapping (D37).
        assert_eq!(
            window_to_document(0.0, 180.0, (640, 360), 100.0, (640, 360), 0),
            Some((0.0, 280.0))
        );
        // A degenerate surface has no extent to divide by.
        assert_eq!(
            window_to_document(10.0, 10.0, (0, 0), 0.0, (640, 360), 0),
            None
        );
    }

    #[test]
    fn should_ignore_window_points_inside_the_chrome_band() {
        // The chrome band occupies the window's top rows (D156): a window
        // point inside the band has no document mapping — the click seam
        // treats it as chrome (the band v0 is draw-only — no action).
        assert_eq!(
            window_to_document(320.0, 0.0, (640, 360), 0.0, (640, 332), 28),
            None,
            "the band's top row"
        );
        assert_eq!(
            window_to_document(320.0, 27.0, (640, 360), 0.0, (640, 332), 28),
            None,
            "the band's last row"
        );
        // The first page row maps to the canvas top (the 1:1 geometry).
        assert_eq!(
            window_to_document(320.0, 28.0, (640, 360), 0.0, (640, 332), 28),
            Some((320.0, 0.0)),
            "the first page row maps to the canvas top"
        );
        // A window point below the band shifts into canvas space and the
        // scroll offset rides (the D37 shape under the band).
        assert_eq!(
            window_to_document(100.0, 78.0, (640, 360), 50.0, (640, 332), 28),
            Some((100.0, 100.0)),
            "the band offset + the scroll shift the mapped y"
        );
        // A degenerate page region (the surface height at or below the
        // band) has no mapping at all — the point rides below the band's
        // rows but the surface carries no page extent.
        assert_eq!(
            window_to_document(320.0, 30.0, (640, 20), 0.0, (640, 0), 28),
            None,
            "the band eats the surface"
        );
    }

    #[test]
    fn should_focus_a_clicked_link_and_blur_on_any_other_click() {
        // "AB " link run + span "AB" run (the gap between them misses).
        let result = layout("<body><a href=\"basic.html\">AB</a> <span>AB</span></body>");
        let mut focus = FocusState::new();
        assert_eq!(focus.focused(), None, "nothing starts focused");
        // Click the link: it focuses.
        let link = hit_test(&result, 5.0, 8.0).expect("the link hit");
        assert!(focus.click(Some(&link)), "focus changed to the link");
        assert_eq!(focus.focused(), Some(&vec![0, 0, 0]));
        // Re-click the same link: idempotent, no change.
        let link = hit_test(&result, 5.0, 8.0).expect("the link hit");
        assert!(!focus.click(Some(&link)), "re-focusing changes nothing");
        // Click the span (an identity, but not a link target): blur.
        let span = hit_test(&result, 25.0, 8.0).expect("the span hit");
        assert!(focus.click(Some(&span)), "focus cleared");
        assert_eq!(focus.focused(), None);
        // Click a miss: stays blurred, no change.
        assert!(!focus.click(None), "a miss on empty focus changes nothing");
    }

    #[test]
    fn should_not_focus_a_non_link_identity() {
        // A <span> run carries an identity but is not a link target.
        let result = layout("<body><span>AB</span></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("the span hit");
        let mut focus = FocusState::new();
        assert!(!focus.click(Some(&hit)), "a span is not focusable");
        assert_eq!(focus.focused(), None);
    }

    #[test]
    fn should_not_focus_an_anchor_without_href() {
        // D39: an anchor without href is not a link target.
        let result = layout("<body><a>AB</a></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("the anchor hit");
        assert!(hit.run.identity.is_some(), "the anchor carries an identity");
        let mut focus = FocusState::new();
        assert!(
            !focus.click(Some(&hit)),
            "an href-less anchor is not focusable"
        );
        assert_eq!(focus.focused(), None);
    }

    // Leg 23 (form control widgets): form controls are focusable. Each
    // control is a single run (D39 geometry over its value text), so the
    // click -> focus -> ring path that links use works for controls too.

    #[test]
    fn should_focus_a_clicked_text_input() {
        let result = layout("<body><input type=\"text\" value=\"AB\"></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("the input's value hit");
        assert_eq!(
            hit.run.identity.as_ref().map(|id| id.tag.as_str()),
            Some("input")
        );
        let mut focus = FocusState::new();
        assert!(focus.click(Some(&hit)), "a text input focuses");
        assert!(focus.focused().is_some());
    }

    #[test]
    fn should_focus_a_clicked_checkbox_and_radio() {
        let result = layout("<body><input type=\"checkbox\"></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("the checkbox hit");
        let mut focus = FocusState::new();
        assert!(focus.click(Some(&hit)), "a checkbox focuses");
        let result = layout("<body><input type=\"radio\" value=\"AB\"></body>");
        let hit = hit_test(&result, 5.0, 8.0).expect("the radio hit");
        let mut focus = FocusState::new();
        assert!(focus.click(Some(&hit)), "a radio focuses");
    }

    #[test]
    fn should_focus_a_clicked_select_textarea_and_button() {
        let cases = [
            (
                "<body><select><option selected>AB</option></select></body>",
                "select",
            ),
            ("<body><textarea>AB</textarea></body>", "textarea"),
            ("<body><button>AB</button></body>", "button"),
        ];
        for (html, tag) in cases {
            let result = layout(html);
            let hit = hit_test(&result, 5.0, 8.0).expect("the control hit");
            assert_eq!(
                hit.run.identity.as_ref().map(|id| id.tag.as_str()),
                Some(tag)
            );
            let mut focus = FocusState::new();
            assert!(focus.click(Some(&hit)), "{tag} focuses");
            assert!(focus.focused().is_some());
        }
    }

    #[test]
    fn should_blur_a_control_when_another_control_is_clicked() {
        let result = layout(
            "<body><input type=\"text\" value=\"AB\"><br><input type=\"text\" value=\"CD\"></body>",
        );
        let mut focus = FocusState::new();
        // Two controls on separate lines (the <br> splits the segments).
        let first = hit_test(&result, 5.0, 8.0).expect("the first control");
        assert!(focus.click(Some(&first)));
        let first_path = focus.focused().cloned();
        let second = hit_test(&result, 5.0, 24.0).expect("the second control");
        assert!(
            focus.click(Some(&second)),
            "focus moves to the second control"
        );
        assert_ne!(
            focus.focused(),
            first_path.as_ref(),
            "the focus moved to a different control"
        );
    }

    #[test]
    fn should_hit_and_focus_an_empty_controls_box() {
        // D45: an empty-valued control has box geometry — a point inside
        // its intrinsic box hits the control run and focuses it (the
        // fragment-less empty control was unclickable before).
        let result = layout("<body><input type=\"text\"></body>");
        let hit = hit_test(&result, 80.0, 8.0).expect("a point inside the box must hit");
        assert_eq!(hit.path, vec![0, 0, 0], "root child 0, segment 0, run 0");
        assert_eq!(hit.run.text, "", "the empty control's zero-text run");
        let mut focus = FocusState::new();
        assert!(focus.click(Some(&hit)), "an empty text input focuses");
        assert!(focus.focused().is_some());
    }

    // --- Radio groups (leg 25) ------------------------------------------------

    #[test]
    fn should_find_radio_siblings_by_name_and_exclude_the_clicked_run() {
        // Three adjacent radios: two "plan" (the first checked) and one
        // "other". The newlines between them are whitespace-only parts —
        // no runs of their own, their gap space joins the preceding run
        // (D39 grouping) — so the radios are runs 0/1/2 of segment 0.
        let result = layout(
            "<body><input type=\"radio\" name=\"plan\" value=\"free\" checked>\n\
             <input type=\"radio\" name=\"plan\" value=\"pro\">\n\
             <input type=\"radio\" name=\"other\" value=\"x\"></body>",
        );
        let radios: Vec<(RunPath, String, bool)> = (0..3)
            .filter_map(|run_index| {
                let laid_run = run_at(&result, &[0, 0, run_index])?;
                let identity = laid_run.identity.as_ref()?;
                Some((
                    vec![0, 0, run_index],
                    identity.name.clone().unwrap_or_default(),
                    identity.checked,
                ))
            })
            .collect();
        assert_eq!(radios.len(), 3, "three radio runs found");
        assert_eq!(radios[0].1, "plan");
        assert_eq!(radios[1].1, "plan");
        assert_eq!(radios[2].1, "other");
        // Clicking the first "plan" radio surfaces the second as its
        // sibling, carrying the sibling's seed checkedness.
        let siblings = radio_siblings(&result, &radios[0].0, "plan");
        assert_eq!(
            siblings,
            vec![(radios[1].0.clone(), false)],
            "the second plan radio, unchecked"
        );
        // The seed checkedness travels with the sibling: clicking the
        // second surfaces the first, checked.
        let siblings = radio_siblings(&result, &radios[1].0, "plan");
        assert_eq!(
            siblings,
            vec![(radios[0].0.clone(), true)],
            "the first plan radio, checked"
        );
        // A different name is a different group.
        assert!(
            radio_siblings(&result, &radios[2].0, "other").is_empty(),
            "no sibling shares the name"
        );
        // A name with no radios finds none.
        assert!(radio_siblings(&result, &[], "missing").is_empty());
    }

    #[test]
    fn should_find_radio_siblings_across_block_levels() {
        // The walk spans block levels: radios inside a div are still found.
        let result = layout(
            "<body><div><input type=\"radio\" name=\"g\" value=\"a\">\n\
             <input type=\"radio\" name=\"g\" value=\"b\"></div></body>",
        );
        // The root box is the body; the div is its child 0, the div's
        // inline group its child 0: the runs are [0, 0, 0, 0] and
        // [0, 0, 0, 1].
        assert_eq!(
            radio_siblings(&result, &[0, 0, 0, 0], "g"),
            vec![(vec![0, 0, 0, 1], false)]
        );
    }
}
