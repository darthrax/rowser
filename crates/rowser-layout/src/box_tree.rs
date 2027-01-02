//! Box tree construction: from a [`rowser_dom`] document + [`rowser_css`]
//! stylesheet to the block/inline box tree layout consumes (leg 15, D34;
//! inline run refinement leg 20, D39).
//!
//! v0 model (D34/D39):
//! - The root is the first `<body>` element; without one, the document's
//!   top-level nodes form a virtual root block. Non-content elements
//!   (`head`, `style`, `script`, `title`, `meta`, `link`, `base`) and
//!   `display: none` subtrees leave the tree.
//! - Element children are either **block boxes** (recursing into their own
//!   [`LayoutBox`]) or **inline content**: contiguous runs of inline
//!   elements and text are grouped (CSS anonymous-inline semantics) into
//!   [`BoxChild::Inline`] segments — `<br>`-delimited, each segment a
//!   source-ordered sequence of [`InlineRun`]s.
//! - Each [`InlineRun`] is one source part (a text node or an inline
//!   element) with its computed style and its interaction identity
//!   ([`RunIdentity`]: the source element's tag and, for `<a href>`, its
//!   target) — the geometry hit-testing needs (D39). Inline elements
//!   recurse: nested inline content produces nested runs inheriting the
//!   element's style (D39; v0 dropped nested inline text, D34).
//! - Whitespace normalization (the v0 `white-space: normal` behavior,
//!   D32/D34): the runs' texts concatenate to the segment's collapsed text
//!   exactly; the single space between two parts' words is owned by the
//!   preceding run (D39). A whitespace-only run with no `<br>` normalizes
//!   away to nothing; an empty segment is a blank line.
//! - Styles come from [`crate::style::compute_style`] (cascade + tag
//!   defaults + v0 inheritance). Per-inline *styling* at paint/metrics
//!   time (different font sizes/colors shaping) is a recorded refinement;
//!   v0 shapes each segment at the containing block's font size (D39).

use rowser_css::Stylesheet;
use rowser_dom::{Document, Element, Node};

use crate::style::{BoxStyle, Display, compute_style};

/// Elements that never produce boxes (non-content elements, D34). Their
/// `<style>` content still feeds the cascade via `stylesheet_from_document`
/// (D33); everything else here is inert for layout.
const SKIP_TAGS: &[&str] = &["head", "style", "script", "title", "meta", "link", "base"];

/// One box of the layout tree: a computed style plus its ordered content
/// (block boxes and inline groups, in source order).
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBox {
    /// The box's computed style ([`crate::style`]).
    pub style: BoxStyle,
    /// The box's content, in source order.
    pub children: Vec<BoxChild>,
    /// The media element identity (the D177 media rendering shape): `Some`
    /// for a `<video>`/`<audio>` box, `None` for every other box.
    pub media: Option<MediaBox>,
}

/// The media element identity of a layout box (the D177 media rendering
/// shape): the D60 parser-assigned element id (the identity token the
/// windowed UI pairs against — the same token the hit-run identities and
/// the realm element map ride; stable under DOM mutations, unlike a
/// tree-order counter) + the tag + the `controls` flag.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaBox {
    /// The D60 parser-assigned element id.
    pub index: usize,
    /// The element's tag (`"video"` or `"audio"`).
    pub tag: String,
    /// Whether the element carries the `controls` attribute (the controls
    /// bar rides it).
    pub controls: bool,
}

/// One content slot of a [`LayoutBox`]: a nested block box, or a group of
/// inline content (D34/D39).
// The size difference between the variants comes from `LayoutBox`'s growth
// with `BoxStyle` (leg 46's positioning fields pushed it past clippy's
// `large_enum_variant` threshold — leg 45's grid track list started it);
// boxing the `Block` variant would be a breaking API change for every
// box-tree consumer (layout, flex, grid, the table flow), and this enum is
// transient per-slot tree state — the difference is a few bytes per box.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum BoxChild {
    /// A nested block-level box.
    Block(LayoutBox),
    /// Inline content: `<br>`-delimited segments, each a source-ordered
    /// sequence of styled runs (D39). Concatenating every run's text in a
    /// segment reproduces the segment's whitespace-normalized text.
    Inline(Vec<InlineSegment>),
}

/// One `<br>`-delimited segment of inline content (D39).
#[derive(Clone, Debug, PartialEq)]
pub struct InlineSegment {
    /// The segment's runs in source order.
    pub runs: Vec<InlineRun>,
}

/// One styled run of inline text (D39): one source part — a text node or
/// an inline element — with the computed style and interaction identity
/// its run carries.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineRun {
    /// The run's normalized text: a contiguous slice of the segment's
    /// normalized text (the runs concatenate to it exactly). It may carry
    /// the gap space attributed to it (D39).
    pub text: String,
    /// The owning element's computed style (bare text inherits the
    /// containing block's style).
    pub style: BoxStyle,
    /// Which source element produced the run, for hit-testing (None for
    /// text outside any inline element).
    pub identity: Option<RunIdentity>,
    /// Whether the run is a form control that lays out as an intrinsic
    /// box while its text is empty (leg 30, D45): an empty-valued control
    /// has no text to shape, so layout gives it a fixed-width box fragment
    /// (the control's stand-in geometry) instead of leaving it
    /// fragment-less — unclickable, unfocusable, invisible. Set on every
    /// control run (`input`/`select`/`textarea`/`button`); layout and
    /// paint act on it only while the run's text is empty, so an edit
    /// that empties a valued control lands on the same box geometry.
    pub intrinsic_box: bool,
}

/// The interaction identity of a run (D39): the source element behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunIdentity {
    /// The element's tag name (ASCII-lowercased by the parser).
    pub tag: String,
    /// The source element's stable document-order id (D60): the identity
    /// token the app maps a window hit onto the hydrated realm element
    /// through — the id the parser assigned at start-tag time and the
    /// hydration element map recorded.
    pub index: usize,
    /// The link target of an `<a href>` run (None for other tags, and for
    /// an anchor without `href`).
    pub href: Option<String>,
    /// The `download` attribute of an `<a>` run (leg 144 — the download
    /// transfer v0): the suggested file name the app's click seam reads to
    /// decide download-vs-navigate without the DOM (the D71 button-type +
    /// D34 option-list precedents); `None` for every other tag and for an
    /// anchor without the attribute. A valueless `<a download>` rides as
    /// the empty value (the parser's valueless-attribute shape). Anchor-
    /// only: the attribute is meaningless on other tags (the HTML
    /// semantics).
    pub download: Option<String>,
    /// The `type` of an `<input>` or `<button>` run, ASCII-lowercased
    /// and defaulting to `"text"` (input) or `"submit"` (button) when the
    /// attribute is missing (HTML semantics; leg 63, D71 extended the
    /// button half); `None` for every other tag. Leg 24: the app reads
    /// the focused control's type from the identity to decide editability
    /// without the DOM.
    pub input_type: Option<String>,
    /// The `name` attribute of a form control run (leg 25): the radio
    /// group key the app spreads a check over; `None` for non-controls
    /// and for controls without the attribute.
    pub name: Option<String>,
    /// Whether a checkbox/radio input starts checked — its `checked`
    /// attribute's presence (leg 25); `false` for every other run. The
    /// live toggled state lives in the app (`FormState`, D42's hybrid);
    /// this is the attribute's seed.
    pub checked: bool,
    /// The `<select>`'s option texts in document order, whitespace-
    /// normalized like run text (leg 34): the list the app steps the
    /// selection through without the DOM. Empty for every other tag and
    /// for a select without options.
    pub options: Vec<String>,
    /// The seed index of the `<select>`'s chosen option (leg 34): the
    /// position of the first option carrying `selected`, or the first
    /// option when none carries it; `None` for every other tag and for a
    /// select without options. The live selection lives in the app
    /// (`FormState`, D42's hybrid); this is the attribute's seed — the
    /// `checked` seed's select counterpart.
    pub selected: Option<usize>,
    /// The submission facts of the run's nearest enclosing `<form>` (leg
    /// 63, D71): `None` outside any form. The app submits a control's
    /// form from the laid-out tree alone (the `name`/`checked`/`options`
    /// precedent, D43).
    pub form: Option<FormFacts>,
}

/// The submission facts of a run's nearest enclosing `<form>` (leg 63,
/// D71): what the app needs to submit the form from the laid-out tree —
/// the form's parser-assigned id as the membership token (two forms with
/// identical action/method stay distinct), its `action` attribute as-is
/// (`None` → the form submits to the current document URL — HTML), and
/// its `method` attribute ASCII lowercased (HTML: the method attribute is
/// case-insensitive; `None` → GET — the HTML default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormFacts {
    /// The enclosing form's parser-assigned element id (the D60 token).
    pub form_index: usize,
    /// The form's `action` attribute as-is; `None` when the form carries
    /// no `action` (HTML: the form submits to the current document URL).
    pub action: Option<String>,
    /// The form's `method` attribute ASCII lowercased; `None` when absent
    /// (HTML default: GET).
    pub method: Option<String>,
}

/// Builds the layout tree for `document` under `sheet`: the root box is the
/// `<body>` element, or a virtual root block over the document's top-level
/// nodes when no `<body>` exists (D34).
#[must_use]
pub fn build(document: &Document, sheet: &Stylesheet) -> LayoutBox {
    // The parent style for the root only supplies inherited properties
    // (black/16px/normal/no family — the CSS initial values).
    let initial = BoxStyle::default();
    match find_element(&document.children, "body") {
        Some(body) => build_element(body, &initial, sheet, &[]),
        None => {
            let root = BoxStyle {
                display: Display::Block,
                ..BoxStyle::default()
            };
            let mut children = Vec::new();
            let mut group = InlineGroup::default();
            process_nodes(
                &document.children,
                &root,
                &None,
                sheet,
                &[],
                &mut children,
                &mut group,
            );
            group.flush_to(&mut children);
            LayoutBox {
                style: root,
                children,
                media: None,
            }
        }
    }
}

/// Pre-order search for the first element with `name` under `nodes`.
fn find_element<'a>(nodes: &'a [Node], name: &str) -> Option<&'a Element> {
    for node in nodes {
        if let Some(element) = node.as_element() {
            if element.name == name {
                return Some(element);
            }
            if let Some(found) = find_element(&element.children, name) {
                return Some(found);
            }
        }
    }
    None
}

/// Builds one element's box: its computed style plus its processed content.
/// `ancestors` is the element chain above this element (matching context,
/// D33).
fn build_element(
    element: &Element,
    parent_style: &BoxStyle,
    sheet: &Stylesheet,
    ancestors: &[&Element],
) -> LayoutBox {
    let style = compute_style(element, ancestors, sheet, parent_style);
    let mut chain: Vec<&Element> = ancestors.to_vec();
    chain.push(element);
    let mut children = Vec::new();
    let mut group = InlineGroup::default();
    process_nodes(
        &element.children,
        &style,
        &None,
        sheet,
        &chain,
        &mut children,
        &mut group,
    );
    group.flush_to(&mut children);
    // The D177 media shape: a `<video>`/`<audio>` box carries its media
    // identity (the D60 parser-id token + the tag + the controls flag);
    // every other box rides `None`.
    let media = if element.name == "video" || element.name == "audio" {
        Some(MediaBox {
            index: element.id,
            tag: element.name.clone(),
            controls: element.attribute("controls").is_some(),
        })
    } else {
        None
    };
    LayoutBox {
        style,
        children,
        media,
    }
}

/// Walks `nodes` into `out` and the group's pending parts: block-level
/// elements recurse into their own box (flushing the current inline group
/// first), inline elements recurse with their computed style and identity
/// as the parts' context, text nodes join the current group, `<br>` ends
/// the current segment, and `display: none` subtrees drop. The caller
/// flushes the group when `nodes` was the element's own content (D39).
fn process_nodes(
    nodes: &[Node],
    parent_style: &BoxStyle,
    parent_identity: &Option<RunIdentity>,
    sheet: &Stylesheet,
    ancestors: &[&Element],
    out: &mut Vec<BoxChild>,
    group: &mut InlineGroup,
) {
    for node in nodes {
        match node {
            Node::Text(text) => group.pending.push(PendingPart {
                text: text.text.clone(),
                style: parent_style.clone(),
                identity: parent_identity.clone(),
            }),
            Node::Element(element) => {
                if SKIP_TAGS.contains(&element.name.as_str()) {
                    continue;
                }
                let style = compute_style(element, ancestors, sheet, parent_style);
                match style.display {
                    Display::None => continue,
                    Display::Inline => {
                        if element.name == "br" {
                            // A break closes the current segment (empty
                            // segments are blank lines, D34/D39).
                            group.close_segment();
                        } else if is_control(&element.name) {
                            // Leg 23: a form control is a single run
                            // carrying its value — it does not recurse
                            // into its children (a `<select>`'s options
                            // are not separate runs). A hidden input
                            // (control_value None) leaves no run.
                            if let Some(value) = control_value(element) {
                                group.pending.push(PendingPart {
                                    text: value,
                                    style: style.clone(),
                                    identity: Some(identity_for(element, ancestors)),
                                });
                            }
                        } else {
                            let mut chain: Vec<&Element> = ancestors.to_vec();
                            chain.push(element);
                            let identity = Some(identity_for(element, ancestors));
                            process_nodes(
                                &element.children,
                                &style,
                                &identity,
                                sheet,
                                &chain,
                                out,
                                group,
                            );
                        }
                    }
                    Display::Block
                    | Display::Flex
                    | Display::Grid
                    | Display::Table
                    | Display::TableRowGroup
                    | Display::TableRow
                    | Display::TableCell
                    | Display::TableCaption => {
                        group.flush_to(out);
                        let child = build_element(element, parent_style, sheet, ancestors);
                        out.push(BoxChild::Block(child));
                    }
                }
            }
            Node::Doctype(_) | Node::Comment(_) => {}
        }
    }
}

/// The interaction identity of an inline element (D39): its tag, plus the
/// `href` target for anchors, the normalized `type` for inputs and buttons,
/// and the enclosing form's submission facts (leg 63, D71).
fn identity_for(element: &Element, ancestors: &[&Element]) -> RunIdentity {
    // Leg 34: the option list and the chosen option's index ride the
    // identity so the app can step the selection without the DOM (the
    // `name`/`checked` precedent, D43). Fail closed: select-only.
    let (options, selected) = if element.name == "select" {
        select_options(element)
    } else {
        (Vec::new(), None)
    };
    RunIdentity {
        tag: element.name.clone(),
        index: element.id,
        href: if element.name == "a" {
            element.attribute("href").map(str::to_owned)
        } else {
            None
        },
        download: if element.name == "a" {
            element.attribute("download").map(str::to_owned)
        } else {
            None
        },
        input_type: match element.name.as_str() {
            "input" =>
            // HTML semantics: a missing `type` defaults to "text".
            {
                Some(
                    element
                        .attribute("type")
                        .unwrap_or("text")
                        .to_ascii_lowercase(),
                )
            }
            // Leg 63 (D71): a `<button>`'s type rides the identity too —
            // the HTML default is "submit" when the attribute is missing.
            "button" => Some(
                element
                    .attribute("type")
                    .unwrap_or("submit")
                    .to_ascii_lowercase(),
            ),
            _ => None,
        },
        name: if is_control(&element.name) {
            // Leg 25: the control's `name` attribute — the radio group
            // key the app spreads a check over.
            element.attribute("name").map(str::to_owned)
        } else {
            None
        },
        checked: element.name == "input"
            && matches!(
                element
                    .attribute("type")
                    .unwrap_or("text")
                    .to_ascii_lowercase()
                    .as_str(),
                "checkbox" | "radio"
            )
            && element.attribute("checked").is_some(),
        options,
        selected,
        form: form_facts(ancestors),
    }
}

/// The submission facts of the nearest enclosing `<form>` (leg 63, D71):
/// the innermost ancestor form owns the run (HTML forbids nested forms,
/// but the parser keeps them as plain elements — the nearest ancestor is
/// the form owner). `None` outside any form.
fn form_facts(ancestors: &[&Element]) -> Option<FormFacts> {
    // `ancestors` runs outermost-first; the innermost match wins.
    let form = ancestors
        .iter()
        .rev()
        .find(|ancestor| ancestor.name == "form")?;
    Some(FormFacts {
        form_index: form.id,
        action: form.attribute("action").map(str::to_owned),
        method: form
            .attribute("method")
            .map(|method| method.to_ascii_lowercase()),
    })
}

/// A `<select>`'s options (leg 34): the option texts in document order,
/// whitespace-normalized like run text (D39 — so a navigated selection's
/// value matches the run the select first rendered), plus the seed index
/// of the chosen option: the position of the first option carrying
/// `selected`, or the first option when none carries it. An option-less
/// select yields `("", None)`'s shape: `(Vec::new(), None)`.
fn select_options(select: &Element) -> (Vec<String>, Option<usize>) {
    let mut options: Vec<String> = Vec::new();
    let mut seed: Option<usize> = None;
    for node in &select.children {
        if let Some(option) = node.as_element()
            && option.name == "option"
        {
            if option.attribute("selected").is_some() && seed.is_none() {
                seed = Some(options.len());
            }
            options.push(
                option
                    .text_content()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
    }
    // HTML semantics: the first option is chosen when none carries
    // `selected`.
    let seed = seed.or_else(|| (!options.is_empty()).then_some(0));
    (options, seed)
}

/// Rewrites the run at `path` in place (leg 24): the form-edit seam — the
/// app replaces a control run's value text with the edited value, then
/// re-layouts ([`crate::layout::layout_tree`]) so the new text shapes with
/// fresh hit geometry. `path` follows the run's structural path: child
/// indices from this box down to the inline group, then the segment index
/// within the group, then the run index within the segment — the same
/// semantics hit-testing's run paths use. Returns whether the run was
/// found and rewritten; an invalid or truncated path changes nothing and
/// reports `false`.
#[must_use = "a refused path leaves the tree unchanged"]
pub fn set_run_text(tree: &mut LayoutBox, path: &[usize], text: &str) -> bool {
    set_run_text_in(tree, path, text)
}

/// Recursive half of [`set_run_text`]: consumes one child index per block
/// level; at the inline group the remaining path must be exactly
/// `[segment, run]`.
fn set_run_text_in(laid: &mut LayoutBox, path: &[usize], text: &str) -> bool {
    let Some((&index, rest)) = path.split_first() else {
        return false; // The root box is never a run.
    };
    let Some(child) = laid.children.get_mut(index) else {
        return false;
    };
    match child {
        BoxChild::Block(block) => set_run_text_in(block, rest, text),
        BoxChild::Inline(segments) => match rest {
            &[segment, run] => segments
                .get_mut(segment)
                .and_then(|seg| seg.runs.get_mut(run))
                .is_some_and(|laid_run| {
                    laid_run.text = text.to_owned();
                    true
                }),
            _ => false,
        },
    }
}

/// Whether `tag` is a form control that becomes a single run (leg 23).
/// Each control's run carries the control's value as its text and the
/// control's tag as its identity, so hit-testing and focus work over the
/// D39 fragments without the control recursing into its children.
fn is_control(tag: &str) -> bool {
    matches!(tag, "input" | "select" | "textarea" | "button")
}

/// The synthesized value text of a form control (leg 23): the run's text
/// is the control's value, so it shapes and hit-tests like its label.
/// `None` skips the control entirely (no run, no geometry, no focus): a
/// hidden input. The value is a v0 placeholder for the control's content;
/// the editable value/caret state and the control-box rendering land with
/// form interaction (a later leg).
fn control_value(element: &Element) -> Option<String> {
    match element.name.as_str() {
        "input" => {
            let input_type = element.attribute("type").unwrap_or("text");
            match input_type {
                "hidden" => None,
                // A checkbox/radio with no `value` attribute uses the
                // HTML default "on".
                "checkbox" | "radio" => Some(element.attribute("value").unwrap_or("on").to_owned()),
                _ => Some(element.attribute("value").unwrap_or("").to_owned()),
            }
        }
        "textarea" => Some(element.text_content()),
        "select" => Some(selected_option_text(element)),
        "button" => Some(element.text_content()),
        _ => None,
    }
}

/// The value a `<select>` shows (leg 23 v0): the chosen option's text
/// (leg 34: [`select_options`]'s seed), or "" with no options.
fn selected_option_text(select: &Element) -> String {
    let (options, seed) = select_options(select);
    seed.and_then(|index| options.get(index).cloned())
        .unwrap_or_default()
}

/// One raw source part of the current inline group, before normalization
/// and run grouping (internal, D39).
#[derive(Clone, Debug)]
struct PendingPart {
    /// The part's raw text (whitespace unnormalized).
    text: String,
    /// The computed style its run carries.
    style: BoxStyle,
    /// The interaction identity its run carries.
    identity: Option<RunIdentity>,
}

/// Accumulates one block's inline content while walking its children
/// (internal, D39): raw pending parts plus the `<br>`-closed segments
/// already finalized.
#[derive(Default)]
struct InlineGroup {
    /// The raw parts of the segment currently being accumulated.
    pending: Vec<PendingPart>,
    /// The segments closed at `<br>` boundaries, in order.
    segments: Vec<InlineSegment>,
}

impl InlineGroup {
    /// Closes the current segment at a `<br>` (an empty segment is a blank
    /// line, D34/D39).
    fn close_segment(&mut self) {
        self.segments.push(InlineSegment {
            runs: group_runs(std::mem::take(&mut self.pending)),
        });
    }

    /// Emits the group's segments into `out`: the trailing pending parts
    /// become the last segment when they carry real content (whitespace-
    /// only runs normalize away, D34/D39).
    fn flush_to(&mut self, out: &mut Vec<BoxChild>) {
        let trailing = group_runs(std::mem::take(&mut self.pending));
        if !trailing.is_empty() {
            self.segments.push(InlineSegment { runs: trailing });
        }
        if !self.segments.is_empty() {
            out.push(BoxChild::Inline(std::mem::take(&mut self.segments)));
        }
    }
}

/// Groups one segment's raw parts into runs (D39): each part's words are
/// attributed to the part in source order; the single space between two
/// parts' words — when the raw gap carried whitespace — is owned by the
/// preceding run. The runs' texts concatenate to the parts joined and
/// whitespace-normalized (the v0 `white-space: normal` behavior, D34).
fn group_runs(parts: Vec<PendingPart>) -> Vec<InlineRun> {
    let mut runs: Vec<InlineRun> = Vec::new();
    // Per-run byte ranges into `text`, filled as the parts emit.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut text = String::new();
    // Raw whitespace sits in the gap before the next part's first word
    // (the previous part ended with whitespace, or an intervening part
    // was whitespace-only).
    let mut gap_ws = false;
    // The run that owns a gap space: the last run carrying words.
    let mut owner: Option<usize> = None;
    for part in parts {
        let words: Vec<&str> = part.text.split_whitespace().collect();
        let is_control = part
            .identity
            .as_ref()
            .is_some_and(|identity| is_control(&identity.tag));
        if words.is_empty() {
            if part.text.is_empty() && is_control {
                // D45: an empty-valued control is still a run — its
                // intrinsic box (layout) stands in for the missing text.
                // The zero-width range keeps the runs' texts concatenating
                // to the segment's normalized text.
                ranges.push((text.len(), text.len()));
                runs.push(InlineRun {
                    text: String::new(),
                    style: part.style.clone(),
                    identity: part.identity.clone(),
                    intrinsic_box: true,
                });
                continue;
            }
            // Whitespace-only or empty part: no run; its whitespace keeps
            // the gap open for the next part.
            if !part.text.is_empty() {
                gap_ws = true;
            }
            continue;
        }
        // A single space joins the parts when the raw gap carried
        // whitespace (this part may also start with whitespace).
        if !text.is_empty() && (gap_ws || part.text.starts_with(char::is_whitespace)) {
            text.push(' ');
            if let Some(index) = owner {
                ranges[index].1 += 1;
            }
        }
        gap_ws = part.text.ends_with(char::is_whitespace);
        let start = text.len();
        for (index, word) in words.iter().enumerate() {
            if index > 0 {
                text.push(' ');
            }
            text.push_str(word);
        }
        let end = text.len();
        ranges.push((start, end));
        runs.push(InlineRun {
            text: String::new(),
            style: part.style.clone(),
            identity: part.identity.clone(),
            intrinsic_box: is_control,
        });
        owner = Some(runs.len() - 1);
    }
    for (run, (start, end)) in runs.iter_mut().zip(ranges) {
        run.text = text[start..end].to_owned();
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::Length;
    use rowser_dom::parse;
    use rowser_render::Color;

    /// The root's first child as a block box, panicking otherwise.
    fn first_block(root: &LayoutBox) -> &LayoutBox {
        match &root.children[0] {
            BoxChild::Block(block) => block,
            other => panic!("expected a block child, found {other:?}"),
        }
    }

    /// The root's first child's inline segments, panicking otherwise.
    fn first_inline(root: &LayoutBox) -> &[InlineSegment] {
        match &root.children[0] {
            BoxChild::Inline(segments) => segments,
            other => panic!("expected inline content, found {other:?}"),
        }
    }

    /// The first block's inline segments, panicking otherwise.
    fn block_inline(block: &LayoutBox) -> &[InlineSegment] {
        match &block.children[0] {
            BoxChild::Inline(segments) => segments,
            other => panic!("expected inline content, found {other:?}"),
        }
    }

    /// A segment's run texts, panicking otherwise.
    fn run_texts(runs: &[InlineRun]) -> Vec<&str> {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    #[test]
    fn should_root_at_body_and_skip_head_content() {
        let document = parse(
            "<html><head><title>T</title><style>p { color: red }</style></head>\
             <body><p>hi</p></body></html>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        // The root is the body box; the head's title never becomes a box.
        assert_eq!(root.children.len(), 1);
        let p = first_block(&root);
        assert_eq!(
            p.style.color,
            Color::new(255, 0, 0, 255),
            "head <style> still feeds the cascade"
        );
        assert_eq!(p.children.len(), 1);
    }

    #[test]
    fn should_skip_non_content_elements_in_body() {
        let document =
            parse("<body><style>p { margin: 0 }</style><meta charset=\"utf-8\"><p>hi</p></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            1,
            "style/meta leave the tree; only the p remains"
        );
    }

    #[test]
    fn should_keep_block_children_in_source_order() {
        let document = parse("<body><h1>T</h1><p>A</p><div>B</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(root.children.len(), 3);
        for child in &root.children {
            assert!(
                matches!(child, BoxChild::Block(_)),
                "block children stay blocks"
            );
        }
    }

    #[test]
    fn should_group_inline_content_into_styled_runs() {
        let document = parse("<body><div>text <span>and</span>   more</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 1);
        let segments = block_inline(div);
        assert_eq!(segments.len(), 1);
        // D39: each part is a run; the gap spaces are owned by the
        // preceding run; the concatenation is the normalized segment.
        assert_eq!(run_texts(&segments[0].runs), ["text ", "and ", "more"]);
        let concatenated: String = segments[0]
            .runs
            .iter()
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(concatenated, "text and more");
        // Bare text carries the block's style; the span carries its own
        // (no CSS here: both inherit the block's defaults).
        assert_eq!(
            segments[0].runs[0].style.color, segments[0].runs[2].style.color,
            "bare-text runs inherit the containing block's style"
        );
        assert!(
            segments[0].runs[0].identity.is_none(),
            "bare text has no identity"
        );
        assert_eq!(
            segments[0].runs[1].identity,
            Some(RunIdentity {
                tag: "span".to_owned(),
                index: 2,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the <span> carries its tag identity"
        );
    }

    #[test]
    fn should_honor_per_inline_element_styles() {
        let document = parse(
            "<body><style>span { color: red } .b { color: green }</style>\
             <div><span class=\"b\">text</span></div></body>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].style.color,
            Color::new(0, 128, 0, 255),
            "the class wins over the tag selector"
        );
    }

    #[test]
    fn should_capture_link_identity_for_hit_testing() {
        let document = parse(
            "<body><a href=\"basic.html\">Basic</a> <a>anchor</a> \
             <a href=\"#top\">top</a></body>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["Basic ", "anchor ", "top"]);
        let identities: Vec<Option<&RunIdentity>> =
            runs.iter().map(|run| run.identity.as_ref()).collect();
        assert_eq!(
            identities[0],
            Some(&RunIdentity {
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
            })
        );
        assert_eq!(
            identities[1],
            Some(&RunIdentity {
                tag: "a".to_owned(),
                index: 2,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "an <a> without href is not a link target"
        );
        assert_eq!(
            identities[2],
            Some(&RunIdentity {
                tag: "a".to_owned(),
                index: 3,
                href: Some("#top".to_owned()),
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
    }

    #[test]
    fn should_carry_the_download_attribute_on_anchor_identities() {
        // Leg 144 (the download transfer v0): an anchor's `download`
        // attribute rides the identity — the app decides download-vs-
        // navigate at the click seam without the DOM (the D71 button-
        // type + D34 option-list precedents). Anchor-only: the attribute
        // is meaningless on other tags (the HTML semantics); a valueless
        // `<a download>` rides as the empty value (the parser's
        // valueless-attribute shape — the D25 `checked` sibling).
        let document = parse(
            "<body><a href=\"file.bin\" download=\"report.bin\">D</a> \
             <a href=\"plain\">P</a> <a download> V</a> \
             <span download=\"x\">s</span></body>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let runs = &first_inline(&root)[0].runs;
        let identities: Vec<Option<&RunIdentity>> =
            runs.iter().map(|run| run.identity.as_ref()).collect();
        assert_eq!(
            identities[0].and_then(|identity| identity.download.as_deref()),
            Some("report.bin"),
            "the anchor's download attribute rides the identity"
        );
        assert_eq!(
            identities[1].and_then(|identity| identity.download.as_deref()),
            None,
            "an anchor without the attribute carries None"
        );
        assert_eq!(
            identities[2].and_then(|identity| identity.download.as_deref()),
            Some(""),
            "a valueless download attribute rides as the empty value"
        );
        assert_eq!(
            identities[3].and_then(|identity| identity.download.as_deref()),
            None,
            "the attribute is anchor-only"
        );
    }

    #[test]
    fn should_recurse_into_nested_inline_elements() {
        // v0 (D34) flattened inline elements' direct text only, dropping
        // nested inline content; D39 recurses with style inheritance.
        let document =
            parse("<body><style>em { color: red }</style><div><span>a<em>b</em>c</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(
            run_texts(runs),
            ["a", "b", "c"],
            "nested inline text survives"
        );
        assert_eq!(
            runs[1].style.color,
            Color::new(255, 0, 0, 255),
            "the nested <em> carries its own style"
        );
        assert_eq!(
            runs[0].identity, runs[2].identity,
            "both bare parts inherit the <span> identity"
        );
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "span".to_owned(),
                index: 3,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
    }

    #[test]
    fn should_carry_the_source_element_index_in_the_identity() {
        // D60 seam: the run identity carries the source element's stable
        // id — the app maps a window hit onto the hydrated realm element
        // through it. Ids are start-tag order (D60): body 0, div 1,
        // span 2, button 3.
        let document = parse("<body><div><span>s</span></div><button id=\"b\">B</button></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        // The source elements, located structurally in the parsed tree.
        let body = document.children[0].as_element().expect("body");
        let div_el = body.children[0].as_element().expect("div");
        let span_el = div_el.children[0].as_element().expect("span");
        let button_el = body.children[1].as_element().expect("button");
        assert_eq!(
            (body.id, div_el.id, span_el.id, button_el.id),
            (0, 1, 2, 3),
            "the fixture's ids follow start-tag order"
        );
        // The inline run carries its source element's id.
        let div = first_block(&root);
        let span_run = &block_inline(div)[0].runs[0];
        assert_eq!(
            span_run.identity.as_ref().map(|identity| identity.index),
            Some(span_el.id),
            "the inline run carries its source element's id"
        );
        // The control's run rides the body's inline group (D41) — the
        // second child after the div block — and carries the control's id.
        let BoxChild::Inline(button_segments) = &root.children[1] else {
            panic!("expected the button's inline group after the div block");
        };
        let button_run = &button_segments[0].runs[0];
        assert_eq!(
            button_run.identity.as_ref().map(|identity| identity.index),
            Some(button_el.id),
            "the control run carries its source element's id"
        );
    }

    #[test]
    fn should_split_runs_into_segments_at_br() {
        let document = parse("<body><div>a<br>b <span>c</span></div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let segments = block_inline(div);
        assert_eq!(segments.len(), 2);
        assert_eq!(run_texts(&segments[0].runs), ["a"]);
        assert_eq!(run_texts(&segments[1].runs), ["b ", "c"]);
    }

    #[test]
    fn should_keep_doubled_br_as_a_blank_segment() {
        let document = parse("<body><div>a<br><br>b</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let segments = block_inline(div);
        assert_eq!(segments.len(), 3);
        assert!(
            segments[1].runs.is_empty(),
            "the doubled break's blank line"
        );
        assert_eq!(run_texts(&segments[2].runs), ["b"]);
    }

    #[test]
    fn should_flush_inline_content_around_block_children() {
        let document = parse("<body><div>text<div>inner</div>tail</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 3, "inline-before, block, inline-after");
        assert!(
            matches!(&div.children[0], BoxChild::Inline(s) if run_texts(&s[0].runs) == ["text"])
        );
        assert!(matches!(&div.children[1], BoxChild::Block(_)));
        assert!(
            matches!(&div.children[2], BoxChild::Inline(s) if run_texts(&s[0].runs) == ["tail"])
        );
    }

    #[test]
    fn should_drop_display_none_subtrees() {
        let document = parse(
            "<body><style>.x { display: none }</style><div class=\"x\">text</div><p>kept</p></body>",
        );
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            1,
            "the display:none div leaves the tree"
        );
        let p = first_block(&root);
        assert!(matches!(p.style.display, crate::style::Display::Block));
    }

    #[test]
    fn should_classify_table_roles_as_block_children() {
        // Leg 43 (D51): the table display roles classify as block children
        // (the table layout algorithm consumes the structure); they never
        // join an inline group.
        let root =
            build_html("<body><table><caption>c</caption><tr><td>t</td></tr></table></body>");
        let table = first_block(&root);
        assert_eq!(table.style.display, crate::style::Display::Table);
        assert_eq!(table.children.len(), 2, "caption + row, no inline group");
        let caption = first_block_of(table, 0);
        assert_eq!(caption.style.display, crate::style::Display::TableCaption);
        let row = first_block_of(table, 1);
        assert_eq!(row.style.display, crate::style::Display::TableRow);
        let cell = first_block_of(row, 0);
        assert_eq!(cell.style.display, crate::style::Display::TableCell);
    }

    /// The first block child of `box` at `index` (panicking otherwise).
    fn first_block_of(box_: &LayoutBox, index: usize) -> &LayoutBox {
        match &box_.children[index] {
            BoxChild::Block(child) => child,
            other => panic!("expected a block child at {index}, found {other:?}"),
        }
    }

    #[test]
    fn should_normalize_whitespace_at_group_boundaries() {
        let document = parse("<body><div>\n  hello   world \n</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        assert_eq!(div.children.len(), 1);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(run_texts(runs), ["hello world"]);
    }

    #[test]
    fn should_drop_whitespace_only_groups() {
        let document = parse("<body>   \n  </body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert!(
            root.children.is_empty(),
            "whitespace-only body content groups to nothing"
        );
    }

    #[test]
    fn should_drop_whitespace_only_parts_without_runs() {
        // D39: a part with no words produces no run; its whitespace keeps
        // the gap open but emits nothing of its own.
        let document = parse("<body><div>text <span>  </span> more</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(
            run_texts(runs),
            ["text ", "more"],
            "the empty span leaves no run"
        );
        let concatenated: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(concatenated, "text more");
    }

    #[test]
    fn should_concatenate_adjacent_parts_without_a_gap_space() {
        // D34 precedent: parts joined without whitespace between them
        // concatenate (a comment leaves no gap).
        let document = parse("<body><div>a<!--x-->b</div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(run_texts(runs), ["a", "b"]);
        let concatenated: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(concatenated, "ab");
    }

    #[test]
    fn should_inherit_styles_into_child_boxes() {
        let document =
            parse("<body><style>.c { color: green }</style><p class=\"c\">text</p></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let p = first_block(&root);
        assert_eq!(p.style.color, Color::new(0, 128, 0, 255));
    }

    #[test]
    fn should_use_a_virtual_root_without_body() {
        let document = parse("<div>hi</div><p>there</p>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        assert_eq!(
            root.children.len(),
            2,
            "top-level blocks land in the virtual root"
        );
        assert!(matches!(&root.children[0], BoxChild::Block(_)));
    }

    #[test]
    fn should_treat_unknown_tags_as_inline_with_identity() {
        let document = parse("<body><div><foo>bar</foo></div></body>");
        let sheet = rowser_css::stylesheet_from_document(&document);
        let root = build(&document, &sheet);
        let div = first_block(&root);
        let runs = &block_inline(div)[0].runs;
        assert_eq!(run_texts(runs), ["bar"]);
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "foo".to_owned(),
                index: 2,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "unknown inline tags keep their identity"
        );
    }

    // Leg 23 (form control widgets): each form control is a single run
    // carrying the control's value as its text and the control's tag as its
    // identity — the geometry and focusability hit-testing needs. The
    // control does not recurse into its children (a `<select>`'s options are
    // not separate runs; the select shows the selected option once).

    /// Builds the layout tree for `html` (helper for the control tests).
    fn build_html(html: &str) -> LayoutBox {
        let document = parse(html);
        let sheet = rowser_css::stylesheet_from_document(&document);
        build(&document, &sheet)
    }

    #[test]
    fn should_give_a_text_input_a_run_with_its_value() {
        let root = build_html("<body><input type=\"text\" value=\"ada\"></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["ada"], "the input shows its value");
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: Some("text".to_owned()),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the input carries its tag identity"
        );
    }

    #[test]
    fn should_give_a_checkbox_a_run_with_its_value() {
        // A checkbox with no `value` attribute uses the HTML default "on".
        let root = build_html("<body><input type=\"checkbox\"></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["on"], "the default checkbox value");
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: Some("checkbox".to_owned()),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
        // An explicit value wins.
        let root = build_html("<body><input type=\"radio\" value=\"pro\"></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["pro"], "the radio's value attribute");
    }

    #[test]
    fn should_carry_the_name_and_checked_attributes_on_control_identities() {
        // Leg 25: the identity carries the control's static toggle
        // metadata — the `name` (the radio group key) and the `checked`
        // attribute's seed checkedness.
        let root = build_html("<body><input type=\"checkbox\" name=\"notify\" checked></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: Some("checkbox".to_owned()),
                name: Some("notify".to_owned()),
                checked: true,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the checkbox carries its name and checked seed"
        );
        // A radio without `checked` starts unchecked; its name still seeds.
        let root = build_html("<body><input type=\"radio\" name=\"plan\" value=\"pro\"></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: Some("radio".to_owned()),
                name: Some("plan".to_owned()),
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
        // Checkedness is gated on the checkbox/radio types: a text input
        // keeps its name but never starts checked. (It carries a value —
        // an empty-valued control produces no run, the D41 refinement.)
        let root = build_html("<body><input type=\"text\" name=\"q\" value=\"x\" checked></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: Some("text".to_owned()),
                name: Some("q".to_owned()),
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "a text input's checked attribute carries no checkedness"
        );
        // Non-controls carry no name/checkedness even with the attributes.
        let root = build_html("<body><span name=\"x\" checked>AB</span></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "span".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "fail closed: only form controls carry toggle metadata"
        );
    }

    #[test]
    fn should_skip_a_hidden_input() {
        let root = build_html("<body><input type=\"hidden\" value=\"x\"></body>");
        assert!(
            root.children.is_empty(),
            "a hidden input produces no run (no geometry, no focus)"
        );
    }

    #[test]
    fn should_give_a_select_the_selected_option_text() {
        let root = build_html(
            "<body><select><option value=\"red\">Red</option>\
             <option value=\"green\" selected>Green</option>\
             <option value=\"blue\">Blue</option></select></body>",
        );
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            run_texts(runs),
            ["Green"],
            "the select shows the selected option once; options are not separate runs"
        );
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "select".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: vec!["Red".to_owned(), "Green".to_owned(), "Blue".to_owned()],
                selected: Some(1),
                form: None,
            })
        );
    }

    #[test]
    fn should_give_a_select_the_first_option_when_none_selected() {
        let root =
            build_html("<body><select><option>Red</option><option>Green</option></select></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["Red"], "the first option is the default");
    }

    #[test]
    fn should_carry_a_selects_options_and_seed_on_its_identity() {
        // Leg 34 (D47): the option list and the chosen option's index
        // ride the identity — the app steps the selection through them
        // without the DOM (the `name`/`checked` precedent, D43).
        let root = build_html(
            "<body><select><option>A</option><option selected>B</option><option>C</option></select></body>",
        );
        let runs = &first_inline(&root)[0].runs;
        let identity = runs[0]
            .identity
            .as_ref()
            .expect("the select carries an identity");
        assert_eq!(
            identity.options,
            ["A", "B", "C"],
            "options in document order"
        );
        assert_eq!(
            identity.selected,
            Some(1),
            "the `selected` attribute seeds the index"
        );
    }

    #[test]
    fn should_default_the_select_seed_to_the_first_option() {
        // No option carries `selected`: the first option is chosen
        // (the `selected_option_text` default — leg 34 shares the walk).
        let root = build_html("<body><select><option>A</option><option>B</option></select></body>");
        let runs = &first_inline(&root)[0].runs;
        let identity = runs[0]
            .identity
            .as_ref()
            .expect("the select carries an identity");
        assert_eq!(identity.options, ["A", "B"]);
        assert_eq!(
            identity.selected,
            Some(0),
            "the first option seeds the index"
        );
    }

    #[test]
    fn should_carry_no_options_for_an_option_less_select() {
        // Fail closed: an option-less select carries no options and no
        // seed — its run is still the D45 intrinsic box, and the app
        // lets the arrows fall through to scroll.
        let root = build_html("<body><select></select></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            run_texts(runs),
            [""],
            "the empty select keeps its D45 box run"
        );
        let identity = runs[0]
            .identity
            .as_ref()
            .expect("the select carries an identity");
        assert!(identity.options.is_empty(), "no options to navigate");
        assert_eq!(identity.selected, None, "no seed without options");
    }

    #[test]
    fn should_carry_no_options_for_non_selects() {
        // Fail closed: the option fields are select-only.
        let root = build_html(
            "<body><span>hi</span><input type=\"text\" value=\"x\"><button>B</button></body>",
        );
        let runs = &first_inline(&root)[0].runs;
        for run in runs {
            let identity = run
                .identity
                .as_ref()
                .expect("controls and text carry identities");
            assert!(
                identity.options.is_empty(),
                "{} carries no options",
                identity.tag
            );
            assert_eq!(identity.selected, None, "{} carries no seed", identity.tag);
        }
    }

    #[test]
    fn should_give_a_textarea_its_content() {
        let root = build_html("<body><textarea>hello</textarea></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["hello"], "the textarea shows its content");
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "textarea".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
    }

    #[test]
    fn should_give_a_button_its_content() {
        let root = build_html("<body><button type=\"submit\">Send</button></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["Send"], "the button shows its label");
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "button".to_owned(),
                index: 1,
                href: None,
                download: None,
                // Leg 63 (D71): the button type rides the identity.
                input_type: Some("submit".to_owned()),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            })
        );
    }

    #[test]
    fn should_keep_control_runs_inline_with_surrounding_text() {
        // A control inside a label joins the label's inline group: the
        // label text, the control's value, and the label's trailing text
        // are separate runs in source order.
        let root = build_html("<body><label><input type=\"checkbox\"> Notify me</label></body>");
        let runs = &first_inline(&root)[0].runs;
        // The v0 whitespace model (D39) attributes the single gap space
        // between two parts' words to the preceding run, so the checkbox
        // run carries the trailing gap ("on "); the fragment excludes it
        // (whitespace extends no fragment), so hit geometry is unaffected.
        assert_eq!(
            run_texts(runs),
            ["on ", "Notify me"],
            "the checkbox value (plus its gap) and the label text are separate runs"
        );
        assert_eq!(
            runs[0].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 2,
                href: None,
                download: None,
                input_type: Some("checkbox".to_owned()),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the control keeps its own identity inside the label"
        );
        assert_eq!(
            runs[1].identity,
            Some(RunIdentity {
                tag: "label".to_owned(),
                index: 1,
                href: None,
                download: None,
                input_type: None,
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the label text carries the label identity"
        );
    }

    // Leg 30 (D45): an empty-valued control is still a run — it carries
    // the intrinsic-box marker so layout gives it box geometry (an empty
    // control has no text to shape, and fragment-less means unclickable).
    // Whitespace-only and non-control empty parts still normalize away.

    #[test]
    fn should_give_an_empty_text_input_an_intrinsic_run() {
        let root = build_html("<body><p>AB <input type=\"text\"></p></body>");
        let runs = &block_inline(first_block(&root))[0].runs;
        assert_eq!(
            run_texts(runs),
            ["AB", ""],
            "the empty input is a zero-text run after the label text"
        );
        assert!(
            runs[1].intrinsic_box,
            "the empty input carries the intrinsic-box marker"
        );
        assert_eq!(
            runs[1].identity,
            Some(RunIdentity {
                tag: "input".to_owned(),
                index: 2,
                href: None,
                download: None,
                input_type: Some("text".to_owned()),
                name: None,
                checked: false,
                options: Vec::new(),
                selected: None,
                form: None,
            }),
            "the empty input keeps its identity"
        );
    }

    #[test]
    fn should_give_empty_textarea_button_and_select_intrinsic_runs() {
        // Every control family's empty shape: an empty textarea, an
        // empty button, and a select with no options all show nothing.
        let root =
            build_html("<body><textarea></textarea><button></button><select></select></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["", "", ""], "three empty control runs");
        assert!(
            runs.iter().all(|run| run.intrinsic_box),
            "every empty control carries the marker"
        );
        let tags: Vec<&str> = runs
            .iter()
            .map(|run| {
                run.identity
                    .as_ref()
                    .map(|id| id.tag.as_str())
                    .unwrap_or("?")
            })
            .collect();
        assert_eq!(tags, ["textarea", "button", "select"], "in source order");
    }

    #[test]
    fn should_leave_a_whitespace_only_part_without_a_run() {
        // The D39 normalization holds for non-controls: a whitespace-only
        // span and an empty span produce no runs (only empty controls do).
        let root = build_html("<body><p>AB <span> </span><span></span></p></body>");
        let runs = &block_inline(first_block(&root))[0].runs;
        assert_eq!(run_texts(runs), ["AB"], "the empty parts normalize away");
        assert!(
            !runs.iter().any(|run| run.intrinsic_box),
            "no intrinsic marker outside controls"
        );
    }

    #[test]
    fn should_carry_the_intrinsic_marker_on_a_value_carrying_control() {
        // The marker rides on every control run (layout and paint act on
        // it only while the run's text is empty), so an edit that empties
        // a valued control lands on the same box geometry.
        let root = build_html("<body><input type=\"text\" value=\"AB\"></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(run_texts(runs), ["AB"]);
        assert!(
            runs[0].intrinsic_box,
            "the marker is on the control run, valued or not"
        );
    }

    // Leg 24 (form editing): the control identity carries the input's
    // `type` (normalized — no attribute defaults to "text"), so the app can
    // tell an editable text input from a checkbox/radio from the focused
    // run alone; and `set_run_text` rewrites a control run's value text in
    // place — the edited-value seam the app's re-layout path applies.

    /// The run identities' `input_type` field, panicking without identity.
    fn input_types(runs: &[InlineRun]) -> Vec<Option<&str>> {
        runs.iter()
            .map(|run| {
                run.identity
                    .as_ref()
                    .and_then(|id| id.input_type.as_deref())
            })
            .collect()
    }

    #[test]
    fn should_carry_the_input_type_in_the_control_identity() {
        let root = build_html(
            "<body><input type=\"text\" value=\"AB\"><input value=\"CD\">\
             <input type=\"checkbox\"><input type=\"password\" value=\"pw\"></body>",
        );
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            input_types(runs),
            vec![
                Some("text"),
                Some("text"),
                Some("checkbox"),
                Some("password")
            ],
            "the type attribute rides the identity; a missing type defaults to text"
        );
    }

    #[test]
    fn should_not_carry_an_input_type_outside_inputs_and_buttons() {
        // Leg 63 (D71) extends the pair: `<input>` and `<button>` carry
        // an input_type; every other tag stays `None`.
        let root = build_html(
            "<body><textarea>hi</textarea><select><option>A</option></select>\
             <span>C</span></body>",
        );
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            input_types(runs),
            vec![None, None, None],
            "only <input>/<button> carry an input_type"
        );
    }

    #[test]
    fn should_set_run_text_at_a_run_path() {
        // div wraps the input: the run's path is [0 (div), 0 (inline
        // group), 0 (segment), 0 (run)] — the RunPath semantics hit-testing
        // uses (child indices to the inline group, then segment, then run).
        let mut root = build_html("<body><div><input type=\"text\" value=\"AB\"></div></body>");
        assert!(set_run_text(&mut root, &[0, 0, 0, 0], "AC"));
        let div = first_block(&root);
        assert_eq!(run_texts(&block_inline(div)[0].runs), ["AC"]);
        // A root-level inline group names the run with three indices.
        let mut root = build_html("<body><input type=\"text\" value=\"AB\"></body>");
        assert!(set_run_text(&mut root, &[0, 0, 0], "AC"));
        assert_eq!(run_texts(&first_inline(&root)[0].runs), ["AC"]);
    }

    #[test]
    fn should_refuse_an_invalid_run_path() {
        let mut root = build_html("<body><div><input type=\"text\" value=\"AB\"></div></body>");
        assert!(
            !set_run_text(&mut root, &[7, 0, 0, 0], "X"),
            "no such root child"
        );
        assert!(
            !set_run_text(&mut root, &[0, 9, 0, 0], "X"),
            "no such segment"
        );
        assert!(!set_run_text(&mut root, &[0, 0, 0, 9], "X"), "no such run");
        assert!(
            !set_run_text(&mut root, &[0, 0, 0], "X"),
            "the path must end exactly at a run within the inline group"
        );
        assert!(
            !set_run_text(&mut root, &[], "X"),
            "the root box is never a run"
        );
        // A refused path changes nothing.
        assert_eq!(run_texts(&block_inline(first_block(&root))[0].runs), ["AB"]);
    }

    // Leg 63 (D71): form association — a run inside a `<form>` carries the
    // form's submission facts on its identity (the form's parser-assigned
    // id as the membership token, its `action` as-is, its `method` ASCII
    // lowercased), so the app can submit the form from the laid-out tree
    // alone (the `name`/`checked`/`options` precedent, D43). The `<button>`
    // type rides the identity too (HTML default: "submit").

    #[test]
    fn should_capture_form_facts_on_a_control_inside_a_form() {
        // Document order: body 0, form 1, input 2 (the D60 convention).
        let root = build_html(
            "<body><form action=\"/search\" method=\"POST\"><input name=\"q\" value=\"x\"></form></body>",
        );
        // The form is a block: its control run lives in its own inline group.
        let form = first_block(&root);
        let runs = &block_inline(form)[0].runs;
        assert_eq!(run_texts(runs), ["x"], "the control's value run");
        assert_eq!(
            runs[0].identity.as_ref().and_then(|id| id.form.clone()),
            Some(FormFacts {
                form_index: 1,
                action: Some("/search".to_owned()),
                method: Some("post".to_owned()),
            }),
            "the control carries its form's facts; the method lowercases"
        );
    }

    #[test]
    fn should_capture_form_facts_on_any_inline_run_inside_a_form() {
        // The association is uniform: every inline run inside the form
        // carries it (a span's text run included), not only controls.
        let root = build_html(
            "<body><form action=\"/s\"><span>hi</span><input name=\"q\" value=\"x\"></form></body>",
        );
        let form = first_block(&root);
        let runs = &block_inline(form)[0].runs;
        assert_eq!(run_texts(runs), ["hi", "x"]);
        for run in runs {
            assert_eq!(
                run.identity.as_ref().and_then(|id| id.form.clone()),
                Some(FormFacts {
                    form_index: 1,
                    action: Some("/s".to_owned()),
                    method: None,
                }),
                "every run inside the form carries its facts"
            );
        }
    }

    #[test]
    fn should_capture_no_form_facts_outside_a_form() {
        // A control and a link outside any form carry no facts (the
        // common page shape — the field stays `None`).
        let root = build_html("<body><input name=\"q\"><a href=\"x\">L</a></body>");
        let runs = &first_inline(&root)[0].runs;
        assert!(
            runs.iter()
                .all(|run| run.identity.as_ref().is_some_and(|id| id.form.is_none())),
            "no form owner: no facts"
        );
    }

    #[test]
    fn should_let_the_nearest_form_own_a_control() {
        // HTML forbids nested forms, but the parser keeps them as plain
        // elements: the innermost ancestor form owns the control.
        // Document order: body 0, outer form 1, inner form 2, input 3.
        let root = build_html(
            "<body><form action=\"/outer\"><form action=\"/inner\"><input name=\"q\"></form></form></body>",
        );
        // The inner form is the outer form's first block child.
        let outer = first_block(&root);
        let inner = first_block(outer);
        let runs = &block_inline(inner)[0].runs;
        assert_eq!(
            runs[0].identity.as_ref().and_then(|id| id.form.clone()),
            Some(FormFacts {
                form_index: 2,
                action: Some("/inner".to_owned()),
                method: None,
            }),
            "the nearest form owns the control"
        );
    }

    #[test]
    fn should_capture_a_form_without_action_or_method() {
        // The form exists but carries no attributes: the facts are
        // present with `None` action (HTML: the form submits to the
        // current document URL) and `None` method (HTML default: GET).
        let root = build_html("<body><form><input name=\"q\"></form></body>");
        let form = first_block(&root);
        let runs = &block_inline(form)[0].runs;
        assert_eq!(
            runs[0].identity.as_ref().and_then(|id| id.form.clone()),
            Some(FormFacts {
                form_index: 1,
                action: None,
                method: None,
            }),
            "the bare form's facts ride with None fields"
        );
    }

    #[test]
    fn should_carry_the_button_type_with_submit_as_default() {
        // Leg 63 (D71): a `<button>`'s type rides the identity like an
        // input's — the HTML default is "submit" when the attribute is
        // missing, and the value lowercases (the method attribute's
        // case-insensitivity shape).
        let root = build_html("<body><button>B</button><button type=\"BUTTON\">C</button></body>");
        let runs = &first_inline(&root)[0].runs;
        assert_eq!(
            input_types(runs),
            vec![Some("submit"), Some("button")],
            "the button type rides; missing defaults to submit"
        );
    }

    #[test]
    fn should_give_a_video_element_a_block_box_with_its_media_identity() {
        // The D177 media shape: `<video>` rides a block box at its default
        // size, carrying the media identity (the D60 parser-id token +
        // the tag + the controls flag).
        let root = build_html("<body><video src=\"t.wav\"></video></body>");
        let video = first_block(&root);
        assert_eq!(
            video.media,
            Some(MediaBox {
                index: 1,
                tag: "video".to_owned(),
                controls: false,
            }),
            "the video box carries its media identity (the parser id token)"
        );
        assert_eq!(
            video.style.width,
            Length::Px(300.0),
            "the default video width"
        );
        assert_eq!(
            video.style.height,
            Length::Px(150.0),
            "the default video height"
        );
    }

    #[test]
    fn should_hide_an_audio_element_without_controls_from_the_box_tree() {
        // The HTML/UA shape: a controls-less `<audio>` lands no box.
        let root = build_html("<body><audio src=\"t.wav\"></audio></body>");
        assert!(
            root.children.is_empty(),
            "a controls-less `<audio>` lands no box (the display: none shape)"
        );
    }

    #[test]
    fn should_attach_the_controls_flag_to_an_audio_bar_identity() {
        let root = build_html("<body><audio src=\"t.wav\" controls></audio></body>");
        let audio = first_block(&root);
        assert_eq!(
            audio.media,
            Some(MediaBox {
                index: 1,
                tag: "audio".to_owned(),
                controls: true,
            }),
            "the audio bar identity carries the controls flag"
        );
        assert_eq!(
            audio.style.height,
            Length::Px(28.0),
            "the bar-height default"
        );
    }

    #[test]
    fn should_nest_media_identities_by_document_order() {
        // The identity token is the parser id — stable under nesting (the
        // D60 shape; no tree-order counter to shift).
        let root =
            build_html("<body><div><video src=\"v\"></video></div><audio controls></audio></body>");
        let div = first_block(&root);
        let video = first_block(div);
        assert_eq!(
            video.media.as_ref().map(|media| media.index),
            Some(2),
            "the nested video keeps its parser id (2 — the div rides 1)"
        );
        let audio = match &root.children[1] {
            BoxChild::Block(block) => block,
            other => panic!("expected the audio block child, found {other:?}"),
        };
        assert_eq!(
            audio.media.as_ref().map(|media| media.index),
            Some(3),
            "the sibling audio rides the next parser id (3)"
        );
    }
}
