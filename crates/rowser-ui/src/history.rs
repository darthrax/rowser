//! The history listing's display layer (D138 — features.md C4's listing
//! half): the pure formatting/mapping surface the windowed history page
//! rides. It maps the D136 visit store's rows ([`Visit`]) onto the
//! document the windowed presentation builds — the UTC timestamp
//! formatting, the row label (the title with the URL fallback), and the
//! escaped listing HTML (the search/clear forms + the visit rows + the
//! empty state).
//!
//! The layer stays pure (the D86/D88 pure-helper precedent): epoch
//! milliseconds in, strings out — no store handle, no FS/IO, no windowed
//! types. The store's limits (the listing cap, the search query) ride the
//! caller; the row cap is the presentation's concern (the app wiring).
//!
//! Tests: the unit tests at the bottom drive the pure functions (the
//! timestamp vectors cross-checked against an independent Python
//! encoder — the D39 measure-before-derive posture, the D136 ULID-vector
//! precedent); the doctest rides the listing shape.

use rowser_storage::Visit;

/// The search form's `action` token (the D138 internal-intercept shape):
/// the windowed history page's search form carries it, and the app's
/// submission intercept matches it to re-render the listing instead of
/// navigating (the page is internal — no fetch target). The token never
/// reaches the navigation surface (the intercept precedes action
/// resolution).
pub const SEARCH_FORM_ACTION: &str = "rowser-history:search";

/// The clear-all form's `action` token — the sibling of
/// [`SEARCH_FORM_ACTION`]: the app's intercept matches it to clear the
/// store and re-render.
pub const CLEAR_FORM_ACTION: &str = "rowser-history:clear";

/// The search form's query field name — the app's intercept reads the
/// submitted pair under this name (one source with the generated
/// document).
pub const SEARCH_QUERY_FIELD: &str = "q";

/// One history listing row: the display shape mapped from a D136
/// [`Visit`] (the fields ride as-is — the D136 opaque posture extends;
/// no normalization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The visited URL, as recorded (the row's anchor target).
    pub url: String,
    /// The opaque site key the visit belongs to (rides for the future
    /// per-site surfaces — the v0 listing does not read it).
    pub site: String,
    /// The page title at visit time, when known (the row label's source
    /// — the [`HistoryEntry::label`] fallback).
    pub title: Option<String>,
    /// The visit time in milliseconds since the Unix epoch (UTC — the
    /// D68 host-driven wall-time shape).
    pub visited_at_ms: u64,
}

impl HistoryEntry {
    /// Maps one store row onto the display shape (the fields ride as-is —
    /// the D136 opaque posture extends).
    #[must_use]
    pub fn from_visit(visit: &Visit) -> HistoryEntry {
        HistoryEntry {
            url: visit.url.clone(),
            site: visit.site.clone(),
            title: visit.title.clone(),
            visited_at_ms: visit.visited_at_ms,
        }
    }

    /// The row's link label: the title when known, the URL as the
    /// fallback (the browser's listing shape).
    #[must_use]
    pub fn label(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.url)
    }

    /// The row's formatted visit time (the [`format_visit_time`] shape —
    /// the UTC `YYYY-MM-DD HH:MM:SS`).
    #[must_use]
    pub fn time_text(&self) -> String {
        format_visit_time(self.visited_at_ms)
    }
}

/// Maps the store's rows onto the display shape, one entry per visit,
/// preserving the order (the newest-first ordering is the store's —
/// D136).
#[must_use]
pub fn entries_from_visits(visits: &[Visit]) -> Vec<HistoryEntry> {
    visits.iter().map(HistoryEntry::from_visit).collect()
}

/// Formats `visited_at_ms` (milliseconds since the Unix epoch) as the
/// UTC civil date-time `YYYY-MM-DD HH:MM:SS` — the from-scratch shape
/// (the D97 from-scratch-primitives precedent: no new dependency for a
/// fixed-format stamp; the civil-from-days algorithm is the Hinnant
/// formulation). The year prints without a width cap (the u64 maximum
/// reaches year 584 million — the arithmetic stays in `i64` range).
///
/// # Examples
///
/// ```
/// assert_eq!(rowser_ui::history::format_visit_time(0), "1970-01-01 00:00:00");
/// assert_eq!(
///     rowser_ui::history::format_visit_time(1_735_689_600_000),
///     "2025-01-01 00:00:00"
/// );
/// ```
#[must_use]
pub fn format_visit_time(visited_at_ms: u64) -> String {
    let seconds = visited_at_ms / 1_000;
    let days = (seconds / 86_400) as i64;
    let second_of_day = seconds % 86_400;
    // The Hinnant civil-from-days algorithm: shift the epoch to the
    // year-0 March-1 era boundary so the leap day lands at the era's end.
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted / 146_097
    } else {
        (shifted - 146_096) / 146_097
    };
    let day_of_era = shifted - era * 146_097; // [0, 146_096]
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365; // [0, 399]
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100); // [0, 365]
    let shifted_month = (5 * day_of_year + 2) / 153; // March-referenced, [0, 11]
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1; // [1, 31]
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    }; // [1, 12]
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        month,
        day,
        second_of_day / 3_600,
        (second_of_day % 3_600) / 60,
        second_of_day % 60
    )
}

/// Builds the windowed history page's document from the listing's rows —
/// the v0 engine vocabulary the fixture suite pinned (the D44/D50 shape:
/// stacked block bands with explicit spacing, no UA margins). The
/// document carries:
///
/// - the header band (the fixed title + subtitle);
/// - the search form (the [`SEARCH_FORM_ACTION`] token + the
///   [`SEARCH_QUERY_FIELD`] input baked with `query` — escaped — so the
///   query survives the re-render);
/// - one row per entry — the anchor (the label over the [`HistoryEntry::label`]
///   fallback), the URL line (only when the title differs), and the
///   formatted time — or the empty-state band when there are none;
/// - the clear-all form (the [`CLEAR_FORM_ACTION`] token).
///
/// The URL, title, and query ride escaped (the `&`/`<`/`>`/`"` character
/// references — the tokenizer decodes them back at parse time, so the
/// parsed attribute/text carry the source characters).
///
/// # Examples
///
/// ```
/// use rowser_storage::Visit;
/// let visit = Visit {
///     id: "01JR0000000000000000000000".to_owned(),
///     url: "https://example.test/a".to_owned(),
///     site: "example.test".to_owned(),
///     title: Some("A page".to_owned()),
///     visited_at_ms: 1_735_689_600_000,
/// };
/// let entries = rowser_ui::history::entries_from_visits(&[visit]);
/// let html = rowser_ui::history::listing_html(&entries, None);
/// assert!(html.contains("<a href=\"https://example.test/a\">A page</a>"));
/// assert!(html.contains("2025-01-01 00:00:00"));
/// ```
#[must_use]
pub fn listing_html(entries: &[HistoryEntry], query: Option<&str>) -> String {
    let mut rows = String::new();
    if entries.is_empty() {
        rows.push_str("  <div class=\"empty\">\n");
        rows.push_str("    <p>NO VISITS RECORDED</p>\n");
        rows.push_str("  </div>\n");
    } else {
        for entry in entries {
            rows.push_str("  <div class=\"visit\">\n");
            rows.push_str(&format!(
                "    <a href=\"{}\">{}</a>\n",
                escape_html(&entry.url),
                escape_html(entry.label())
            ));
            if entry.title.is_some() {
                rows.push_str(&format!(
                    "    <p class=\"url\">{}</p>\n",
                    escape_html(&entry.url)
                ));
            }
            rows.push_str(&format!(
                "    <p class=\"time\">{}</p>\n",
                escape_html(&entry.time_text())
            ));
            rows.push_str("  </div>\n");
        }
    }
    let query_value = query.map_or_else(String::new, |query| {
        format!(" value=\"{}\"", escape_html(query))
    });
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser history</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #1a237e; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .search {{ margin: 0 0 16px }}
  .visit {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }}
  .visit a {{ font-size: 16px; color: #1a237e }}
  .visit p {{ font-size: 12px; margin: 4px 0 0 }}
  .empty {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px }}
  .empty p {{ font-size: 14px; margin: 0 }}
  .clear {{ margin-top: 16px }}
</style>
</head>
<body>
<header class="site-header">
  <h1>HISTORY</h1>
  <p>RECORDED VISITS</p>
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

/// Escapes the document's text/attribute characters (`&`, `<`, `>`, `"`
/// — the character-reference shape the tokenizer decodes back). The
/// single quote stays verbatim (no single-quoted attribute rides the
/// generated document). Crate-internal: the D140 bookmark listing rides
/// the same escape (one source for the generated documents).
pub(crate) fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{
        CLEAR_FORM_ACTION, HistoryEntry, SEARCH_FORM_ACTION, SEARCH_QUERY_FIELD,
        entries_from_visits, format_visit_time, listing_html,
    };
    use rowser_storage::Visit;

    /// Builds a visit with the given fields (the test fixture shape).
    fn visit(url: &str, site: &str, title: Option<&str>, visited_at_ms: u64) -> Visit {
        Visit {
            id: "01JR0000000000000000000000".to_owned(),
            url: url.to_owned(),
            site: site.to_owned(),
            title: title.map(str::to_owned),
            visited_at_ms,
        }
    }

    #[test]
    fn should_format_the_epoch_and_the_day_boundary_vectors() {
        // The vectors cross-checked against an independent Python
        // encoder (the D39 measure-before-derive posture — the D136
        // ULID-vector precedent): the epoch, the millisecond, the second
        // boundary, and the day boundary.
        assert_eq!(format_visit_time(0), "1970-01-01 00:00:00");
        assert_eq!(format_visit_time(1_000), "1970-01-01 00:00:01");
        assert_eq!(format_visit_time(86_399_000), "1970-01-01 23:59:59");
        assert_eq!(format_visit_time(86_400_000), "1970-01-02 00:00:00");
    }

    #[test]
    fn should_format_the_leap_day_vectors() {
        // The century rule: 2000 is a leap year (divisible by 400) and
        // 2100 is not (divisible by 100, not 400) — the March-1 vector
        // after the non-leap February pins the day count either side.
        assert_eq!(format_visit_time(951_782_400_000), "2000-02-29 00:00:00");
        assert_eq!(format_visit_time(1_709_164_800_000), "2024-02-29 00:00:00");
        assert_eq!(format_visit_time(1_709_251_200_000), "2024-03-01 00:00:00");
        assert_eq!(format_visit_time(4_107_542_400_000), "2100-03-01 00:00:00");
    }

    #[test]
    fn should_format_the_realistic_and_the_boundary_vectors() {
        // The realistic 2025 vector, the sub-second remainder (the
        // milliseconds ride the seconds' floor), the year-9999 boundary,
        // and the u64 maximum (the arithmetic stays in range — no
        // overflow, no panic; the value pins the Python cross-check).
        assert_eq!(format_visit_time(1_735_689_600_000), "2025-01-01 00:00:00");
        assert_eq!(format_visit_time(999_999_999_999), "2001-09-09 01:46:39");
        assert_eq!(
            format_visit_time(253_402_300_799_999),
            "9999-12-31 23:59:59"
        );
        assert_eq!(
            format_visit_time(u64::MAX),
            "584556019-04-03 14:25:51",
            "the u64 maximum formats without overflow"
        );
    }

    #[test]
    fn should_map_the_visit_fields_onto_the_entry() {
        // The field mapping: every Visit field rides onto the entry as-is
        // (the display layer adds no normalization — the D136 opaque
        // posture extends).
        let source = visit(
            "https://example.test/a",
            "example.test",
            Some("A page"),
            1_735_689_600_000,
        );
        let entry = HistoryEntry::from_visit(&source);
        assert_eq!(entry.url, "https://example.test/a");
        assert_eq!(entry.site, "example.test");
        assert_eq!(entry.title.as_deref(), Some("A page"));
        assert_eq!(entry.visited_at_ms, 1_735_689_600_000);
    }

    #[test]
    fn should_label_with_the_title_when_known_else_the_url() {
        // The row label: the title when known, the URL as the fallback
        // (the browser's listing shape).
        let titled = HistoryEntry::from_visit(&visit(
            "https://example.test/a",
            "example.test",
            Some("A page"),
            0,
        ));
        assert_eq!(titled.label(), "A page");
        let titleless =
            HistoryEntry::from_visit(&visit("https://example.test/b", "example.test", None, 0));
        assert_eq!(titleless.label(), "https://example.test/b");
    }

    #[test]
    fn should_list_the_entries_in_the_store_order() {
        // The order preservation: `entries_from_visits` maps one-to-one in
        // order (the newest-first ordering is the store's — D136).
        let visits = vec![
            visit("https://example.test/b", "example.test", None, 2),
            visit("https://example.test/a", "example.test", None, 1),
        ];
        let entries = entries_from_visits(&visits);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].url, "https://example.test/b");
        assert_eq!(entries[1].url, "https://example.test/a");
        assert!(entries_from_visits(&[]).is_empty());
    }

    #[test]
    fn should_build_one_link_row_per_entry() {
        // The row shape: one anchor per entry carrying the label + the
        // href + the formatted time; the title rides as a second line
        // only when the label is not already the URL.
        let entries = entries_from_visits(&[
            visit("https://example.test/a", "example.test", Some("A page"), 0),
            visit("https://example.test/b", "example.test", None, 86_400_000),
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
        // parser decodes them back — the tokenizer's reference decode).
        let entries = entries_from_visits(&[visit(
            "https://example.test/?a=1&b=2\"<x>",
            "example.test",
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
        // The empty state: no entries render the empty band and no visit
        // anchor; the forms still ride (the search/clear stay reachable).
        let html = listing_html(&[], None);
        assert!(
            html.contains("NO VISITS RECORDED"),
            "the empty band: {html}"
        );
        assert!(!html.contains("<a href=\"http"), "no visit rows: {html}");
        assert!(
            html.contains(CLEAR_FORM_ACTION),
            "the clear form still rides: {html}"
        );
    }

    #[test]
    fn should_carry_the_clear_form_action() {
        // The clear form's action constant rides the document (the app's
        // intercept matches it — one source with the search form).
        let html = listing_html(&[], None);
        assert!(
            html.contains(&format!("action=\"{CLEAR_FORM_ACTION}\"")),
            "the clear form: {html}"
        );
    }
}
