//! The bookmark listing's display layer (leg 133, D140 — features.md C5's
//! listing half): the pure formatting/mapping surface the windowed
//! bookmark page rides. It maps the D139 bookmark store's rows
//! ([`Bookmark`]) onto the document the windowed presentation builds —
//! the row label (the title with the URL fallback) and the escaped
//! listing HTML (the search form + the bookmark rows with their
//! per-row delete forms + the per-row edit forms + the clear-all form +
//! the empty state). The
//! consumer wiring rides the D138/D140/D141 sibling shapes: the search
//! form + the per-row delete form (the id rides the action token — the
//! D71 hidden-input limit) + the clear-all form (the D138
//! history-clear / D146 download-clear sibling shape, D147) + the
//! per-row edit form (the D148 edit surface — the title/url inputs ride
//! pre-filled, the id rides the action token — the D141 shape).
//!
//! The layer stays pure (the D86/D88/D138 pure-helper precedent): the
//! store's rows in, strings out — no store handle, no FS/IO, no windowed
//! types. The timestamp formatting rides the D138 `format_visit_time`
//! (the epoch-milliseconds → UTC civil date-time shape is the same for
//! the bookmark creation time). The store's limits (the listing cap, the
//! search query) ride the caller; the row cap is the presentation's
//! concern (the app wiring).
//!
//! Tests: the unit tests at the bottom drive the pure functions (the
//! D138 test shape); the doctest rides the listing shape.

use rowser_storage::Bookmark;

/// The search form's `action` token (the D138 internal-intercept shape):
/// the windowed bookmark page's search form carries it, and the app's
/// submission intercept matches it to re-render the listing instead of
/// navigating (the page is internal — no fetch target). The token never
/// reaches the navigation surface (the intercept precedes action
/// resolution).
pub const SEARCH_FORM_ACTION: &str = "rowser-bookmarks:search";

/// The search form's query field name — the app's intercept reads the
/// submitted pair under this name (one source with the generated
/// document).
pub const SEARCH_QUERY_FIELD: &str = "q";

/// The per-row delete form's action token (the D140 sibling of
/// [`SEARCH_FORM_ACTION`]): the row's delete form carries
/// `"{DELETE_FORM_ACTION}:{id}"` — the bookmark's ULID id rides the
/// action token itself, because the engine's form-data collection does
/// not submit hidden inputs (the D71 recorded limit — the row carries no
/// visible id field). The app's intercept strips the prefix and removes
/// the row by id (the D138 clear-form sibling shape).
pub const DELETE_FORM_ACTION: &str = "rowser-bookmarks:delete";

/// The clear-all form's action token (the D138 history-clear / D146
/// download-clear sibling shape): the bookmark listing always carries
/// the clear form (the rows listing and the empty state alike), and the
/// app's intercept matches it and clears the store (the D147 bookmark
/// clear-all surface).
pub const CLEAR_FORM_ACTION: &str = "rowser-bookmarks:clear";

/// The per-row edit form's action token (the D148 edit surface — the
/// D141 delete sibling shape): the row's edit form carries
/// `"{EDIT_FORM_ACTION}:{id}"` — the bookmark's ULID id rides the
/// action token itself (the D71 hidden-input limit — the D141 shape).
/// The app's intercept strips the prefix, collects the form's title/url
/// inputs at their current values, and updates the row by id.
pub const EDIT_FORM_ACTION: &str = "rowser-bookmarks:edit";

/// The edit form's title field name — the app's intercept reads the
/// submitted pair under this name (one source with the generated
/// document).
pub const EDIT_TITLE_FIELD: &str = "title";

/// The edit form's url field name — the app's intercept reads the
/// submitted pair under this name (one source with the generated
/// document).
pub const EDIT_URL_FIELD: &str = "url";

/// One bookmark listing row: the display shape mapped from a D139
/// [`Bookmark`] (the fields ride as-is — the D139 opaque posture
/// extends; no normalization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkEntry {
    /// The bookmark's ULID id, as recorded (the row's delete form rides
    /// it in its action token — the D141 per-row delete affordance).
    pub id: String,
    /// The bookmarked URL, as recorded (the row's anchor target).
    pub url: String,
    /// The page title at bookmark time, when known (the row label's
    /// source — the [`BookmarkEntry::label`] fallback).
    pub title: Option<String>,
    /// The bookmark time in milliseconds since the Unix epoch (UTC —
    /// the D68 host-driven wall-time shape).
    pub created_at_ms: u64,
}

impl BookmarkEntry {
    /// Maps one store row onto the display shape (the fields ride as-is
    /// — the D139 opaque posture extends).
    #[must_use]
    pub fn from_bookmark(bookmark: &Bookmark) -> BookmarkEntry {
        BookmarkEntry {
            id: bookmark.id.clone(),
            url: bookmark.url.clone(),
            title: bookmark.title.clone(),
            created_at_ms: bookmark.created_at_ms,
        }
    }

    /// The row's link label: the title when known, the URL as the
    /// fallback (the browser's listing shape — the D138 `HistoryEntry`
    /// label).
    #[must_use]
    pub fn label(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.url)
    }

    /// The row's formatted creation time — the D138 [`format_visit_time`]
    /// shape (the epoch-milliseconds → UTC civil date-time mapping is the
    /// same for the bookmark creation time).
    #[must_use]
    pub fn time_text(&self) -> String {
        crate::history::format_visit_time(self.created_at_ms)
    }
}

/// Maps the store's rows onto the display shape, one entry per bookmark,
/// preserving the order (the newest-first ordering is the store's —
/// D139).
#[must_use]
pub fn entries_from_bookmarks(bookmarks: &[Bookmark]) -> Vec<BookmarkEntry> {
    bookmarks.iter().map(BookmarkEntry::from_bookmark).collect()
}

/// Builds the windowed bookmark page's document from the listing's rows —
/// the v0 engine vocabulary the fixture suite pinned (the D44/D50 shape:
/// stacked block bands with explicit spacing, no UA margins — the D138
/// listing shape). The document carries:
///
/// - the header band (the fixed title + subtitle);
/// - the search form (the [`SEARCH_FORM_ACTION`] token + the
///   [`SEARCH_QUERY_FIELD`] input baked with `query` — escaped — so the
///   query survives the re-render);
/// - one row per entry — the anchor (the label over the
///   [`BookmarkEntry::label`] fallback), the URL line (only when the
///   title differs), the formatted time, the per-row delete form
///   (the [`DELETE_FORM_ACTION`] token + the row's id — the app's
///   intercept removes the row by id), and the per-row edit form (the
///   [`EDIT_FORM_ACTION`] token + the row's id + the title/url inputs
///   pre-filled with the row's current values — the D148 edit surface)
///   — or the empty-state band when there are none;
/// - the clear-all form (the [`CLEAR_FORM_ACTION`] token — the D138
///   history-clear / D146 download-clear sibling shape, riding the rows
///   listing and the empty state alike).
///
/// The URL, title, and query ride escaped (the `&`/`<`/`>`/`"` character
/// references — the tokenizer decodes them back at parse time, so the
/// parsed attribute/text carry the source characters).
///
/// # Examples
///
/// ```
/// use rowser_storage::Bookmark;
/// let bookmark = Bookmark {
///     id: "01JR0000000000000000000000".to_owned(),
///     url: "https://example.test/a".to_owned(),
///     title: Some("A page".to_owned()),
///     created_at_ms: 1_735_689_600_000,
/// };
/// let entries = rowser_ui::bookmarks::entries_from_bookmarks(&[bookmark]);
/// let html = rowser_ui::bookmarks::listing_html(&entries, None);
/// assert!(html.contains("<a href=\"https://example.test/a\">A page</a>"));
/// assert!(html.contains("2025-01-01 00:00:00"));
/// assert!(html.contains(
///     "action=\"rowser-bookmarks:delete:01JR0000000000000000000000\""
/// ));
/// assert!(html.contains(
///     "action=\"rowser-bookmarks:edit:01JR0000000000000000000000\""
/// ));
/// assert!(html.contains("action=\"rowser-bookmarks:clear\""));
/// ```
#[must_use]
pub fn listing_html(entries: &[BookmarkEntry], query: Option<&str>) -> String {
    let mut rows = String::new();
    if entries.is_empty() {
        rows.push_str("  <div class=\"empty\">\n");
        rows.push_str("    <p>NO BOOKMARKS SAVED</p>\n");
        rows.push_str("  </div>\n");
    } else {
        for entry in entries {
            rows.push_str("  <div class=\"bookmark\">\n");
            rows.push_str(&format!(
                "    <a href=\"{}\">{}</a>\n",
                crate::history::escape_html(&entry.url),
                crate::history::escape_html(entry.label())
            ));
            if entry.title.is_some() {
                rows.push_str(&format!(
                    "    <p class=\"url\">{}</p>\n",
                    crate::history::escape_html(&entry.url)
                ));
            }
            rows.push_str(&format!(
                "    <p class=\"time\">{}</p>\n",
                crate::history::escape_html(&entry.time_text())
            ));
            rows.push_str(&format!(
                "    <form class=\"delete\" method=\"get\" action=\"{DELETE_FORM_ACTION}:{}\">\n",
                crate::history::escape_html(&entry.id)
            ));
            rows.push_str("      <button type=\"submit\">REMOVE</button>\n");
            rows.push_str("    </form>\n");
            rows.push_str(&format!(
                "    <form class=\"edit\" method=\"get\" action=\"{EDIT_FORM_ACTION}:{}\">\n",
                crate::history::escape_html(&entry.id)
            ));
            rows.push_str(&format!(
                "      <input type=\"text\" name=\"{EDIT_TITLE_FIELD}\" value=\"{}\">\n",
                crate::history::escape_html(entry.title.as_deref().unwrap_or(""))
            ));
            rows.push_str(&format!(
                "      <input type=\"text\" name=\"{EDIT_URL_FIELD}\" value=\"{}\">\n",
                crate::history::escape_html(&entry.url)
            ));
            rows.push_str("      <button type=\"submit\">SAVE</button>\n");
            rows.push_str("    </form>\n");
            rows.push_str("  </div>\n");
        }
    }
    let query_value = query.map_or_else(String::new, |query| {
        format!(" value=\"{}\"", crate::history::escape_html(query))
    });
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser bookmarks</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #1a237e; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .search {{ margin: 0 0 16px }}
  .bookmark {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }}
  .bookmark a {{ font-size: 16px; color: #1a237e }}
  .bookmark p {{ font-size: 12px; margin: 4px 0 0 }}
  .delete {{ margin: 8px 0 0 }}
  .edit {{ margin: 8px 0 0 }}
  .empty {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px }}
  .empty p {{ font-size: 14px; margin: 0 }}
  .clear {{ margin-top: 16px }}
</style>
</head>
<body>
<header class="site-header">
  <h1>BOOKMARKS</h1>
  <p>SAVED BOOKMARKS</p>
</header>
<main class="content">
  <form class="search" method="get" action="{SEARCH_FORM_ACTION}">
    <input type="text" name="{SEARCH_QUERY_FIELD}"{query_value}>
    <button type="submit">SEARCH</button>
  </form>
{rows}  <form class="clear" method="get" action="{CLEAR_FORM_ACTION}">
    <button type="submit">CLEAR ALL</button>
  </form>
</main>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::{
        BookmarkEntry, CLEAR_FORM_ACTION, DELETE_FORM_ACTION, EDIT_FORM_ACTION, EDIT_TITLE_FIELD,
        EDIT_URL_FIELD, SEARCH_FORM_ACTION, SEARCH_QUERY_FIELD, entries_from_bookmarks,
        listing_html,
    };
    use rowser_storage::Bookmark;

    /// Builds a bookmark with the given fields (the test fixture shape).
    fn bookmark(url: &str, title: Option<&str>, created_at_ms: u64) -> Bookmark {
        bookmark_with_id("01JR0000000000000000000000", url, title, created_at_ms)
    }

    /// Builds a bookmark with an explicit id (the test fixture shape for
    /// the row-delete affordance — the id rides the delete form's action).
    fn bookmark_with_id(id: &str, url: &str, title: Option<&str>, created_at_ms: u64) -> Bookmark {
        Bookmark {
            id: id.to_owned(),
            url: url.to_owned(),
            title: title.map(str::to_owned),
            created_at_ms,
        }
    }

    #[test]
    fn should_map_the_bookmark_fields_onto_the_entry() {
        // The field mapping: every Bookmark field rides onto the entry
        // as-is (the display layer adds no normalization — the D136/D139
        // opaque posture extends).
        let source = bookmark("https://example.test/a", Some("A page"), 1_735_689_600_000);
        let entry = BookmarkEntry::from_bookmark(&source);
        assert_eq!(entry.id, "01JR0000000000000000000000");
        assert_eq!(entry.url, "https://example.test/a");
        assert_eq!(entry.title.as_deref(), Some("A page"));
        assert_eq!(entry.created_at_ms, 1_735_689_600_000);
    }

    #[test]
    fn should_label_with_the_title_when_known_else_the_url() {
        // The row label: the title when known, the URL as the fallback
        // (the browser's listing shape — the D138 HistoryEntry label).
        let titled =
            BookmarkEntry::from_bookmark(&bookmark("https://example.test/a", Some("A page"), 0));
        assert_eq!(titled.label(), "A page");
        let titleless = BookmarkEntry::from_bookmark(&bookmark("https://example.test/b", None, 0));
        assert_eq!(titleless.label(), "https://example.test/b");
    }

    #[test]
    fn should_list_the_entries_in_the_store_order() {
        // The order preservation: `entries_from_bookmarks` maps one-to-one
        // in order (the newest-first ordering is the store's — D139).
        let bookmarks = vec![
            bookmark("https://example.test/b", None, 2),
            bookmark("https://example.test/a", None, 1),
        ];
        let entries = entries_from_bookmarks(&bookmarks);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].url, "https://example.test/b");
        assert_eq!(entries[1].url, "https://example.test/a");
        assert!(entries_from_bookmarks(&[]).is_empty());
    }

    #[test]
    fn should_build_one_link_row_per_entry() {
        // The row shape: one anchor per entry carrying the label + the
        // href + the formatted time (the D138 visit-row shape rides — the
        // creation time formats through the D138 formatter); the title
        // rides as a second line only when the label is not already the
        // URL.
        let entries = entries_from_bookmarks(&[
            bookmark("https://example.test/a", Some("A page"), 0),
            bookmark("https://example.test/b", None, 86_400_000),
        ]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains("<a href=\"https://example.test/a\">A page</a>"),
            "the titled row's anchor: {html}"
        );
        assert!(
            html.contains("<a href=\"https://example.test/b\">https://example.test/b</a>"),
            "the titleless row's anchor: {html}"
        );
        assert!(
            html.contains("1970-01-01 00:00:00") && html.contains("1970-01-02 00:00:00"),
            "the formatted times ride: {html}"
        );
        assert!(
            html.contains("<p class=\"url\">https://example.test/a</p>"),
            "the titled row carries the URL line: {html}"
        );
    }

    #[test]
    fn should_escape_the_url_and_the_title_in_the_document() {
        // The escaping: the ampersand/angle/quote characters in the URL,
        // the title, and the label ride as character references (the
        // parser decodes them back — the D138 escape shape).
        let entries = entries_from_bookmarks(&[bookmark(
            "https://example.test/?a=1&b=2\"<x>",
            Some("A < B & C \"D\""),
            0,
        )]);
        let html = listing_html(&entries, None);
        assert!(
            !html.contains("<x>"),
            "the raw angle brackets never ride: {html}"
        );
        assert!(html.contains("&amp;"), "the ampersand escapes: {html}");
        assert!(html.contains("&lt;"), "the angle brackets escape: {html}");
        assert!(html.contains("&quot;"), "the quotes escape: {html}");
        assert!(
            html.contains("https://example.test/?a=1&amp;b=2&quot;&lt;x&gt;"),
            "the href carries the escaped URL: {html}"
        );
    }

    #[test]
    fn should_bake_the_query_into_the_search_input() {
        // The search state: the query rides the input's value attribute
        // (escaped), and the form's action + field name ride the module's
        // constants (the app's intercept matches them — one source).
        let html = listing_html(&[], Some("AB C"));
        assert!(
            html.contains(&format!(
                "<form class=\"search\" method=\"get\" action=\"{SEARCH_FORM_ACTION}\">"
            )),
            "the search form's action: {html}"
        );
        assert!(
            html.contains(&format!("name=\"{SEARCH_QUERY_FIELD}\"")),
            "the query field name: {html}"
        );
        assert!(html.contains("value=\"AB C\""), "the query value: {html}");
        // The escaping rides the attribute too.
        let html = listing_html(&[], Some("<x>&\""));
        assert!(
            html.contains("value=\"&lt;x&gt;&amp;&quot;\""),
            "the escaped query value: {html}"
        );
    }

    #[test]
    fn should_present_the_empty_state_without_rows() {
        // The empty state: no entries render the empty band and no
        // bookmark anchor; the search form still rides (the search stays
        // reachable on an empty bookmark listing — the D138 shape).
        let html = listing_html(&[], None);
        assert!(
            html.contains("NO BOOKMARKS SAVED"),
            "the empty band: {html}"
        );
        assert!(!html.contains("<a href=\"http"), "no bookmark rows: {html}");
        assert!(
            html.contains(SEARCH_FORM_ACTION),
            "the search form still rides: {html}"
        );
    }

    #[test]
    fn should_carry_the_search_form_action() {
        // The search form's action constant rides the document (the app's
        // intercept matches it — one source with the generated document).
        let html = listing_html(&[], None);
        assert!(
            html.contains(&format!("action=\"{SEARCH_FORM_ACTION}\"")),
            "the search form: {html}"
        );
    }

    #[test]
    fn should_carry_the_clear_form() {
        // The clear-all affordance (the D138 history-clear / D146
        // download-clear sibling shape): the listing carries the clear
        // form (the [`CLEAR_FORM_ACTION`] token + the CLEAR ALL submit
        // button) on both the rows listing and the empty state (the
        // D141 lesson: the assertion rides the form/button presence).
        let entries =
            entries_from_bookmarks(&[bookmark("https://example.test/a", Some("A page"), 0)]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!("action=\"{CLEAR_FORM_ACTION}\"")),
            "the clear form rides the rows listing: {html}"
        );
        assert!(
            html.contains(">CLEAR ALL</button>"),
            "the CLEAR ALL submit button rides: {html}"
        );
        let html = listing_html(&[], None);
        assert!(
            html.contains(&format!("action=\"{CLEAR_FORM_ACTION}\"")),
            "the clear form rides the empty listing: {html}"
        );
        assert!(
            html.contains(">CLEAR ALL</button>"),
            "the CLEAR ALL submit button rides the empty listing: {html}"
        );
    }

    #[test]
    fn should_carry_a_delete_form_per_row() {
        // The row delete affordance (the D140 sibling shape): every
        // bookmark row carries a delete form whose action rides the
        // [`DELETE_FORM_ACTION`] token followed by `:` and the row's
        // ULID id (the engine's form-data collection does not submit
        // hidden inputs — the D71 recorded limit — so the id rides the
        // action token itself), and the REMOVE submit button triggers
        // it.
        let entries = entries_from_bookmarks(&[
            bookmark_with_id(
                "01JR0000000000000000000001",
                "https://example.test/a",
                Some("A page"),
                0,
            ),
            bookmark_with_id(
                "01JR0000000000000000000002",
                "https://example.test/b",
                None,
                86_400_000,
            ),
        ]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!(
                "action=\"{DELETE_FORM_ACTION}:01JR0000000000000000000001\""
            )),
            "the first row's delete action carries its id: {html}"
        );
        assert!(
            html.contains(&format!(
                "action=\"{DELETE_FORM_ACTION}:01JR0000000000000000000002\""
            )),
            "the second row's delete action carries its id: {html}"
        );
        assert_eq!(
            html.matches("class=\"delete\"").count(),
            2,
            "one delete form per row: {html}"
        );
        assert_eq!(
            html.matches(">REMOVE</button>").count(),
            2,
            "the REMOVE submit button rides per row: {html}"
        );
    }

    #[test]
    fn should_escape_the_id_in_the_delete_action() {
        // The id rides escaped like every other document-sourced string
        // (the D138 escape shape — the store's ULIDs are alphanumeric,
        // but the listing escapes what it emits).
        let entries = entries_from_bookmarks(&[bookmark_with_id(
            "01JR\"<x>",
            "https://example.test/a",
            None,
            0,
        )]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!(
                "action=\"{DELETE_FORM_ACTION}:01JR&quot;&lt;x&gt;\""
            )),
            "the escaped id rides the action: {html}"
        );
    }

    #[test]
    fn should_carry_an_edit_form_per_row() {
        // The row edit affordance (the D148 edit surface — the D141
        // delete sibling shape): every bookmark row carries an edit form
        // whose action rides the [`EDIT_FORM_ACTION`] token followed by
        // `:` and the row's ULID id (the id rides the action token — the
        // D71 hidden-input limit — the D141 shape), the title + url
        // inputs pre-filled with the row's current values (the titleless
        // row's title input rides empty), and the SAVE submit button.
        let entries = entries_from_bookmarks(&[
            bookmark_with_id(
                "01JR0000000000000000000001",
                "https://example.test/a",
                Some("A page"),
                0,
            ),
            bookmark_with_id(
                "01JR0000000000000000000002",
                "https://example.test/b",
                None,
                86_400_000,
            ),
        ]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!(
                "action=\"{EDIT_FORM_ACTION}:01JR0000000000000000000001\""
            )),
            "the first row's edit action carries its id: {html}"
        );
        assert!(
            html.contains(&format!(
                "action=\"{EDIT_FORM_ACTION}:01JR0000000000000000000002\""
            )),
            "the second row's edit action carries its id: {html}"
        );
        assert_eq!(
            html.matches("class=\"edit\"").count(),
            2,
            "one edit form per row: {html}"
        );
        assert_eq!(
            html.matches(">SAVE</button>").count(),
            2,
            "the SAVE submit button rides per row: {html}"
        );
        assert!(
            html.contains(&format!(
                "<input type=\"text\" name=\"{EDIT_TITLE_FIELD}\" value=\"A page\">"
            )),
            "the titled row's title input pre-fills: {html}"
        );
        assert!(
            html.contains(&format!(
                "<input type=\"text\" name=\"{EDIT_URL_FIELD}\" value=\"https://example.test/a\">"
            )),
            "the row's url input pre-fills: {html}"
        );
        assert!(
            html.contains(&format!(
                "<input type=\"text\" name=\"{EDIT_TITLE_FIELD}\" value=\"\">"
            )),
            "the titleless row's title input rides empty: {html}"
        );
    }

    #[test]
    fn should_escape_the_values_in_the_edit_form() {
        // The edit form's pre-filled values ride escaped like every
        // other document-sourced string (the D138 escape shape — the
        // tokenizer decodes the references back at parse time).
        let entries = entries_from_bookmarks(&[bookmark(
            "https://example.test/?a=1&b=2",
            Some("A < B & \"C\""),
            0,
        )]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains("value=\"A &lt; B &amp; &quot;C&quot;\""),
            "the escaped title rides the input: {html}"
        );
        assert!(
            html.contains("value=\"https://example.test/?a=1&amp;b=2\""),
            "the escaped url rides the input: {html}"
        );
    }

    #[test]
    fn should_carry_no_edit_form_in_the_empty_state() {
        // The empty state carries no rows, so no edit form rides (the
        // D141 lesson shape — the assertion rides the form/button
        // absence; the CSS rule may ride).
        let html = listing_html(&[], None);
        assert!(
            !html.contains("<form class=\"edit\"") && !html.contains(">SAVE</button>"),
            "no edit form on the empty listing (the CSS rule may ride — and the \
             header's SAVED BOOKMARKS substring is not the SAVE button): {html}"
        );
    }

    #[test]
    fn should_carry_no_delete_form_in_the_empty_state() {
        // The empty state carries no rows, so no delete form rides (the
        // search form still rides — the D138/D140 shape).
        let html = listing_html(&[], None);
        assert!(
            !html.contains("<form class=\"delete\"") && !html.contains("REMOVE"),
            "no delete form on the empty listing (the CSS rule may ride): {html}"
        );
        assert!(
            html.contains(SEARCH_FORM_ACTION),
            "the search form still rides: {html}"
        );
    }
}
