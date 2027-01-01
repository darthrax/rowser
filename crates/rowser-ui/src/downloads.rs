//! The download shelf listing's display layer (leg 136, D143 —
//! features.md C6's listing half): the pure formatting/mapping surface
//! the windowed download shelf page rides. It maps the D142 download
//! store's rows ([`Download`]) onto the document the windowed
//! presentation builds — the state labels, the progress text (the
//! human-readable byte units + the percentage — the D149 shape), the
//! UTC timestamp formatting (the creation + the completed times), and
//! the escaped listing HTML (the search form + the rows with their
//! per-row delete forms + the empty state).
//!
//! The layer stays pure (the D86/D88/D138 pure-helper precedent): the
//! store's rows in, strings out — no store handle, no FS/IO, no windowed
//! types. The timestamp formatting rides the D138 `format_visit_time`
//! (the epoch-milliseconds → UTC civil date-time shape is the same for
//! the download creation time). The store's limits (the listing cap, the
//! search query) ride the caller; the row cap is the presentation's
//! concern (the app wiring). The consumer wiring rides the D138/D140/
//! D141 sibling shapes: the search form + the per-row delete form (the
//! id rides the action token — the D71 hidden-input limit) + the
//! clear-all form (the D138 history-clear sibling shape, D146) + the
//! per-row retry form on failed rows (leg 147 — features.md C6's
//! "retry" — the D141/D144 sibling shape).
//!
//! Tests: the unit tests at the bottom drive the pure functions (the
//! D138 test shape); the doctest rides the listing shape.

use rowser_storage::{Download, DownloadState};

/// The search form's `action` token (the D138/D140 internal-intercept
/// shape): the windowed download shelf's search form carries it, and the
/// app's submission intercept matches it to re-render the listing
/// instead of navigating (the page is internal — no fetch target). The
/// token never reaches the navigation surface (the intercept precedes
/// action resolution).
pub const SEARCH_FORM_ACTION: &str = "rowser-downloads:search";

/// The search form's query field name — the app's intercept reads the
/// submitted pair under this name (one source with the generated
/// document).
pub const SEARCH_QUERY_FIELD: &str = "q";

/// The per-row delete form's action token (the D141 sibling of
/// [`SEARCH_FORM_ACTION`]): the row's delete form carries
/// `"{DELETE_FORM_ACTION}:{id}"` — the download's ULID id rides the
/// action token itself, because the engine's form-data collection does
/// not submit hidden inputs (the D71 recorded limit — the row carries no
/// visible id field). The app's intercept strips the prefix and removes
/// the row by id (the D138 clear-form sibling shape).
pub const DELETE_FORM_ACTION: &str = "rowser-downloads:delete";

/// The per-row retry form's action token (leg 147 — the D141/D144
/// sibling of [`DELETE_FORM_ACTION`]): a failed row's retry form carries
/// `"{RETRY_FORM_ACTION}:{id}"` — the download's ULID id rides the
/// action token itself (the D71 hidden-input limit — the row carries no
/// visible id field). The app's intercept strips the prefix and re-drives
/// the transfer for the row (the failed row's retry affordance —
/// features.md C6's "retry").
pub const RETRY_FORM_ACTION: &str = "rowser-downloads:retry";

/// The clear-all form's action token (the D138 history-clear sibling
/// shape): the shelf listing always carries the clear form (the rows
/// listing and the empty state alike), and the app's intercept matches
/// it and clears the store (the D146 download clear-all surface).
pub const CLEAR_FORM_ACTION: &str = "rowser-downloads:clear";

/// One download shelf row: the display shape mapped from a D142
/// [`Download`] (the fields ride as-is — the D136/D139 opaque posture
/// extends; no normalization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadEntry {
    /// The download's ULID id, as recorded (the row's delete form rides
    /// it in its action token — the D141 sibling shape).
    pub id: String,
    /// The downloaded URL, as recorded (the row's source-url line).
    pub url: String,
    /// The file name as recorded (the row's label — the producer layer
    /// owns the safe-filename handling (M14); the display rides what the
    /// store holds).
    pub filename: String,
    /// The download's lifecycle state (the shelf label renders through
    /// [`DownloadEntry::state_text`]).
    pub state: DownloadState,
    /// The bytes received so far (the progress text's numerator).
    pub bytes_received: u64,
    /// The total size in bytes when known (the progress text's
    /// denominator — `None` renders the indeterminate shape).
    pub total_bytes: Option<u64>,
    /// The download start time in milliseconds since the Unix epoch
    /// (UTC — the D68 host-driven wall-time shape).
    pub created_at_ms: u64,
    /// The time the download reached a terminal state, when it did (the
    /// D149 completed-time row rides it — the row renders the line only
    /// when recorded; the creation time stays the always-present time).
    pub completed_at_ms: Option<u64>,
}

impl DownloadEntry {
    /// Maps one store row onto the display shape (the fields ride as-is
    /// — the D136/D139 opaque posture extends).
    #[must_use]
    pub fn from_download(download: &Download) -> DownloadEntry {
        DownloadEntry {
            id: download.id.clone(),
            url: download.url.clone(),
            filename: download.filename.clone(),
            state: download.state.clone(),
            bytes_received: download.bytes_received,
            total_bytes: download.total_bytes,
            created_at_ms: download.created_at_ms,
            completed_at_ms: download.completed_at_ms,
        }
    }

    /// The row's state label: the uppercase shelf label for the
    /// lifecycle state (the from-scratch shape — the D142 lowercase wire
    /// form stays the store's private mapping; the display owns the
    /// rendering).
    #[must_use]
    pub fn state_text(&self) -> &'static str {
        match self.state {
            DownloadState::Initiated => "INITIATED",
            DownloadState::Running => "RUNNING",
            DownloadState::Completed => "COMPLETED",
            DownloadState::Failed => "FAILED",
            DownloadState::Canceled => "CANCELED",
        }
    }

    /// The row's progress text (the D149 shape): the known total
    /// renders `received / total (pct%)` with the human-readable byte
    /// units ([`format_bytes`] rides both sides; the percentage is the
    /// floor integer clamped to 100); the unknown total renders the
    /// indeterminate `received` shape (the browser's shelf shape for
    /// unknown sizes). A zero total rides no percentage (the division
    /// has no denominator).
    #[must_use]
    pub fn progress_text(&self) -> String {
        let received = format_bytes(self.bytes_received);
        match self.total_bytes {
            Some(total) if total > 0 => {
                let percent = ((self.bytes_received as u128 * 100) / total as u128).min(100);
                format!("{} / {} ({}%)", received, format_bytes(total), percent)
            }
            Some(total) => format!("{} / {}", received, format_bytes(total)),
            None => received,
        }
    }

    /// The row's formatted creation time — the D138 [`format_visit_time`]
    /// shape (the epoch-milliseconds → UTC civil date-time mapping is the
    /// same for the download creation time).
    #[must_use]
    pub fn time_text(&self) -> String {
        crate::history::format_visit_time(self.created_at_ms)
    }

    /// The row's completed-time line (the D149 shape) — `Some` when the
    /// download carries a recorded terminal time (the D138
    /// [`format_visit_time`] shape); `None` for the non-terminal or
    /// never-finished row (the listing rides no line — the creation
    /// time stays the row's only always-present time).
    #[must_use]
    pub fn completed_time_text(&self) -> Option<String> {
        self.completed_at_ms.map(crate::history::format_visit_time)
    }
}

/// Formats a byte count with the human-readable units (the D149 shape —
/// the browser's shelf convention: SI decimal units, one decimal place
/// above the byte unit): `0 B`, `999 B`, `1.0 KB`, `1.5 KB`, `1.0 MB`,
/// `1.0 GB`, `1.0 TB`. The unit ladder stops at TB; the threshold
/// rounding edge rides as-is (999,999 bytes formats `1000.0 KB` — the
/// unit-bump rounding rides a recorded refinement).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1_000.0 && unit < UNITS.len() - 1 {
        value /= 1_000.0;
        unit += 1;
    }
    format!("{:.1} {}", value, UNITS[unit])
}

/// Maps the store's rows onto the display shape, one entry per download,
/// preserving the order (the newest-first ordering is the store's —
/// D142).
#[must_use]
pub fn entries_from_downloads(downloads: &[Download]) -> Vec<DownloadEntry> {
    downloads.iter().map(DownloadEntry::from_download).collect()
}

/// Builds the windowed download shelf page's document from the listing's
/// rows — the v0 engine vocabulary the fixture suite pinned (the
/// D44/D50 shape: stacked block bands with explicit spacing, no UA
/// margins — the D138/D140 listing shape). The document carries:
///
/// - the header band (the fixed title + subtitle);
/// - the search form (the [`SEARCH_FORM_ACTION`] token + the
///   [`SEARCH_QUERY_FIELD`] input baked with `query` — escaped — so the
///   query survives the re-render);
/// - one row per entry — the filename row anchor (the source-url
///   navigation — the href is the row's source url, escaped, and the
///   D68 click wiring navigates it like any page link — the D153
///   shape), the state label, the progress text, the source-url line,
///   the formatted creation time, the completed-time line (when
///   recorded — the D149 shape), the per-row delete form (the
///   [`DELETE_FORM_ACTION`] token + the row's id — the app's intercept
///   removes the row by id), and — on failed rows only — the per-row
///   retry form (the [`RETRY_FORM_ACTION`] token + the row's id — the
///   app's intercept re-drives the transfer — leg 147, features.md
///   C6's "retry") — or the empty-state band when there are
///   none;
/// - the clear-all form (the [`CLEAR_FORM_ACTION`] token — the D138
///   history-clear sibling shape, riding the rows listing and the empty
///   state alike).
///
/// The filename, the url, and the query ride escaped (the `&`/`<`/`>`/`"`
/// character references — the tokenizer decodes them back at parse time,
/// so the parsed text carries the source characters).
///
/// # Examples
///
/// ```
/// use rowser_storage::{Download, DownloadState};
/// let download = Download {
///     id: "01JR0000000000000000000000".to_owned(),
///     url: "https://example.test/file.bin".to_owned(),
///     filename: "file.bin".to_owned(),
///     state: DownloadState::Completed,
///     bytes_received: 1024,
///     total_bytes: Some(1024),
///     created_at_ms: 1_735_689_600_000,
///     completed_at_ms: Some(1_735_689_660_000),
/// };
/// let entries = rowser_ui::downloads::entries_from_downloads(&[download.clone()]);
/// let html = rowser_ui::downloads::listing_html(&entries, None);
/// assert!(html.contains("<a href=\"https://example.test/file.bin\">file.bin</a>"));
/// assert!(html.contains("<p class=\"state\">COMPLETED</p>"));
/// assert!(html.contains("<p class=\"progress\">1.0 KB / 1.0 KB (100%)</p>"));
/// assert!(html.contains("2025-01-01 00:00:00"));
/// assert!(html.contains("<p class=\"completed\">2025-01-01 00:01:00</p>"));
/// assert!(html.contains(
///     "action=\"rowser-downloads:delete:01JR0000000000000000000000\""
/// ));
/// assert!(html.contains("action=\"rowser-downloads:clear\""));
/// assert!(
///     !html.contains(">RETRY</button>"),
///     "the completed row carries no retry form"
/// );
/// let failed = Download {
///     state: DownloadState::Failed,
///     ..download
/// };
/// let failed_html = rowser_ui::downloads::listing_html(
///     &rowser_ui::downloads::entries_from_downloads(&[failed]),
///     None,
/// );
/// assert!(failed_html.contains(
///     "action=\"rowser-downloads:retry:01JR0000000000000000000000\""
/// ));
/// assert!(failed_html.contains(">RETRY</button>"));
/// ```
#[must_use]
pub fn listing_html(entries: &[DownloadEntry], query: Option<&str>) -> String {
    let mut rows = String::new();
    if entries.is_empty() {
        rows.push_str("  <div class=\"empty\">\n");
        rows.push_str("    <p>NO DOWNLOADS</p>\n");
        rows.push_str("  </div>\n");
    } else {
        for entry in entries {
            rows.push_str("  <div class=\"download\">\n");
            rows.push_str(&format!(
                "    <a href=\"{}\">{}</a>\n",
                crate::history::escape_html(&entry.url),
                crate::history::escape_html(&entry.filename)
            ));
            rows.push_str(&format!(
                "    <p class=\"state\">{}</p>\n",
                entry.state_text()
            ));
            rows.push_str(&format!(
                "    <p class=\"progress\">{}</p>\n",
                crate::history::escape_html(&entry.progress_text())
            ));
            rows.push_str(&format!(
                "    <p class=\"url\">{}</p>\n",
                crate::history::escape_html(&entry.url)
            ));
            rows.push_str(&format!(
                "    <p class=\"time\">{}</p>\n",
                crate::history::escape_html(&entry.time_text())
            ));
            if let Some(completed) = entry.completed_time_text() {
                rows.push_str(&format!(
                    "    <p class=\"completed\">{}</p>\n",
                    crate::history::escape_html(&completed)
                ));
            }
            rows.push_str(&format!(
                "    <form class=\"delete\" method=\"get\" action=\"{DELETE_FORM_ACTION}:{}\">\n",
                crate::history::escape_html(&entry.id)
            ));
            rows.push_str("      <button type=\"submit\">REMOVE</button>\n");
            rows.push_str("    </form>\n");
            if entry.state == DownloadState::Failed {
                rows.push_str(&format!(
                    "    <form class=\"retry\" method=\"get\" action=\"{RETRY_FORM_ACTION}:{}\">\n",
                    crate::history::escape_html(&entry.id)
                ));
                rows.push_str("      <button type=\"submit\">RETRY</button>\n");
                rows.push_str("    </form>\n");
            }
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
<title>rowser downloads</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #1a237e; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .search {{ margin: 0 0 16px }}
  .download {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }}
  .download a {{ font-size: 16px; color: #1a237e }}
  .download p {{ font-size: 12px; margin: 4px 0 0 }}
  .delete {{ margin: 8px 0 0 }}
  .retry {{ margin: 8px 0 0 }}
  .empty {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px }}
  .empty p {{ font-size: 14px; margin: 0 }}
  .clear {{ margin-top: 16px }}
</style>
</head>
<body>
<header class="site-header">
  <h1>DOWNLOADS</h1>
  <p>DOWNLOAD HISTORY</p>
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
        CLEAR_FORM_ACTION, DELETE_FORM_ACTION, DownloadEntry, RETRY_FORM_ACTION,
        SEARCH_FORM_ACTION, SEARCH_QUERY_FIELD, entries_from_downloads, format_bytes, listing_html,
    };
    use rowser_storage::{Download, DownloadState};

    /// Builds a download with the given fields (the test fixture shape).
    fn download(url: &str, filename: &str, created_at_ms: u64) -> Download {
        download_with_id("01JR0000000000000000000000", url, filename, created_at_ms)
    }

    /// Builds a download with an explicit id (the test fixture shape for
    /// the row-delete affordance — the id rides the delete form's action).
    fn download_with_id(id: &str, url: &str, filename: &str, created_at_ms: u64) -> Download {
        Download {
            id: id.to_owned(),
            url: url.to_owned(),
            filename: filename.to_owned(),
            state: DownloadState::Initiated,
            bytes_received: 0,
            total_bytes: None,
            created_at_ms,
            completed_at_ms: None,
        }
    }

    #[test]
    fn should_map_the_download_fields_onto_the_entry() {
        // The field mapping: every Download field rides onto the entry
        // as-is (the display layer adds no normalization — the D136/D139
        // opaque posture extends).
        let source = Download {
            id: "01JR0000000000000000000001".to_owned(),
            url: "https://example.test/a".to_owned(),
            filename: "a.bin".to_owned(),
            state: DownloadState::Running,
            bytes_received: 512,
            total_bytes: Some(1024),
            created_at_ms: 1_735_689_600_000,
            completed_at_ms: None,
        };
        let entry = DownloadEntry::from_download(&source);
        assert_eq!(entry.id, "01JR0000000000000000000001");
        assert_eq!(entry.url, "https://example.test/a");
        assert_eq!(entry.filename, "a.bin");
        assert_eq!(entry.state, DownloadState::Running);
        assert_eq!(entry.bytes_received, 512);
        assert_eq!(entry.total_bytes, Some(1024));
        assert_eq!(entry.created_at_ms, 1_735_689_600_000);
        assert_eq!(entry.completed_at_ms, None);
    }

    #[test]
    fn should_label_the_state_for_every_state() {
        // The state label: every lifecycle state carries its uppercase
        // shelf label (the from-scratch shape — the D142 lowercase wire
        // form stays the store's private mapping).
        let cases = [
            (DownloadState::Initiated, "INITIATED"),
            (DownloadState::Running, "RUNNING"),
            (DownloadState::Completed, "COMPLETED"),
            (DownloadState::Failed, "FAILED"),
            (DownloadState::Canceled, "CANCELED"),
        ];
        for (state, label) in cases {
            let entry = DownloadEntry {
                id: String::new(),
                url: String::new(),
                filename: String::new(),
                state,
                bytes_received: 0,
                total_bytes: None,
                created_at_ms: 0,
                completed_at_ms: None,
            };
            assert_eq!(entry.state_text(), label);
        }
    }

    #[test]
    fn should_render_the_progress_with_and_without_a_total() {
        // The progress text (the D149 shape): the known total renders
        // "received / total (pct%)" with the human-readable byte units;
        // the unknown total renders the indeterminate "received" shape
        // (the browser's shelf shape for unknown sizes).
        let known = DownloadEntry {
            id: String::new(),
            url: String::new(),
            filename: String::new(),
            state: DownloadState::Running,
            bytes_received: 512,
            total_bytes: Some(1024),
            created_at_ms: 0,
            completed_at_ms: None,
        };
        assert_eq!(known.progress_text(), "512 B / 1.0 KB (50%)");
        let unknown = DownloadEntry {
            total_bytes: None,
            ..known
        };
        assert_eq!(unknown.progress_text(), "512 B");
    }

    #[test]
    fn should_render_the_percentage_edge_shapes() {
        // The percentage edges (D149): the floor integer percentage
        // clamps at 100 (a received count past the recorded total never
        // rides above 100%), the floor rounding rides (1/3 → 33%), and
        // a zero total rides no percentage (the division has no
        // denominator).
        let entry = |bytes_received: u64, total_bytes: Option<u64>| DownloadEntry {
            id: String::new(),
            url: String::new(),
            filename: String::new(),
            state: DownloadState::Running,
            bytes_received,
            total_bytes,
            created_at_ms: 0,
            completed_at_ms: None,
        };
        assert_eq!(
            entry(2048, Some(1024)).progress_text(),
            "2.0 KB / 1.0 KB (100%)"
        );
        assert_eq!(entry(1, Some(3)).progress_text(), "1 B / 3 B (33%)");
        assert_eq!(entry(0, Some(0)).progress_text(), "0 B / 0 B");
        assert_eq!(entry(5, Some(0)).progress_text(), "5 B / 0 B");
    }

    #[test]
    fn should_format_bytes_with_units() {
        // The byte formatting (D149 — the browser's shelf convention):
        // SI decimal units with one decimal place above the byte unit;
        // the unit ladder stops at TB; the threshold rounding edge
        // rides (999,999 bytes → "1000.0 KB" — the recorded
        // refinement).
        let cases = [
            (0u64, "0 B"),
            (999, "999 B"),
            (1_000, "1.0 KB"),
            (1_536, "1.5 KB"),
            (999_999, "1000.0 KB"),
            (1_000_000, "1.0 MB"),
            (1_500_000, "1.5 MB"),
            (1_000_000_000, "1.0 GB"),
            (1_500_000_000, "1.5 GB"),
            (1_000_000_000_000, "1.0 TB"),
        ];
        for (bytes, expected) in cases {
            assert_eq!(format_bytes(bytes), expected, "the {bytes} shape");
        }
    }

    #[test]
    fn should_render_the_completed_time_when_recorded() {
        // The completed-time read (D149): a recorded terminal time
        // formats through the D138 `format_visit_time` shape; the
        // unrecorded row reads `None` (the listing rides no line).
        let entry = DownloadEntry {
            id: String::new(),
            url: String::new(),
            filename: String::new(),
            state: DownloadState::Completed,
            bytes_received: 1024,
            total_bytes: Some(1024),
            created_at_ms: 1_735_689_600_000,
            completed_at_ms: Some(1_735_689_660_000),
        };
        assert_eq!(
            entry.completed_time_text().as_deref(),
            Some("2025-01-01 00:01:00")
        );
        let unfinished = DownloadEntry {
            completed_at_ms: None,
            ..entry
        };
        assert_eq!(unfinished.completed_time_text(), None);
    }

    #[test]
    fn should_carry_the_completed_time_row_when_the_download_finished() {
        // The completed-time row (D149): the finished row rides the
        // completed line after the creation-time line; the row without
        // a recorded terminal time rides no line (the creation time
        // stays the always-present time).
        let finished = entries_from_downloads(&[Download {
            id: "01JR0000000000000000000000".to_owned(),
            url: "https://example.test/a".to_owned(),
            filename: "a.bin".to_owned(),
            state: DownloadState::Completed,
            bytes_received: 1024,
            total_bytes: Some(1024),
            created_at_ms: 1_735_689_600_000,
            completed_at_ms: Some(1_735_689_660_000),
        }]);
        let html = listing_html(&finished, None);
        assert!(
            html.contains("<p class=\"completed\">2025-01-01 00:01:00</p>"),
            "the completed line rides: {html}"
        );
        let unfinished = entries_from_downloads(&[download(
            "https://example.test/a",
            "a.bin",
            1_735_689_600_000,
        )]);
        let html = listing_html(&unfinished, None);
        assert!(
            !html.contains("class=\"completed\""),
            "the unfinished row rides no completed line: {html}"
        );
    }

    #[test]
    fn should_list_the_entries_in_the_store_order() {
        // The order preservation: `entries_from_downloads` maps one-to-one
        // in order (the newest-first ordering is the store's — D142).
        let downloads = vec![
            download("https://example.test/b", "b", 2),
            download("https://example.test/a", "a", 1),
        ];
        let entries = entries_from_downloads(&downloads);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].filename, "b");
        assert_eq!(entries[1].filename, "a");
        assert!(entries_from_downloads(&[]).is_empty());
    }

    #[test]
    fn should_build_one_row_per_entry() {
        // The row shape: one band per entry carrying the filename row
        // anchor, the state label, the progress text, the source url,
        // and the formatted time (the D138/D140 band shape — the row
        // anchor rides the D153 source-url navigation: the href is the
        // row's source url and the D68 click wiring navigates it).
        let entries = entries_from_downloads(&[
            download("https://example.test/a", "a.bin", 0),
            download("https://example.test/b", "b.bin", 86_400_000),
        ]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains("<a href=\"https://example.test/a\">a.bin</a>"),
            "the filename row anchor rides: {html}"
        );
        assert!(
            html.contains("<p class=\"state\">INITIATED</p>"),
            "the state label rides: {html}"
        );
        assert!(
            html.contains("<p class=\"progress\">0 B</p>"),
            "the indeterminate progress rides: {html}"
        );
        assert!(
            html.contains("<p class=\"url\">https://example.test/a</p>"),
            "the source url rides: {html}"
        );
        assert!(
            html.contains("1970-01-01 00:00:00") && html.contains("1970-01-02 00:00:00"),
            "the formatted times ride: {html}"
        );
        assert_eq!(
            html.matches("class=\"download\"").count(),
            2,
            "one row per entry: {html}"
        );
    }

    #[test]
    fn should_escape_the_filename_and_the_url_in_the_document() {
        // The escaping: the ampersand/angle/quote characters in the
        // filename and the url ride as character references (the parser
        // decodes them back — the D138 escape shape).
        let entries = entries_from_downloads(&[download(
            "https://example.test/?a=1&b=2\"<x>",
            "a < B & C \"D\".bin",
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
            html.contains("href=\"https://example.test/?a=1&amp;b=2&quot;&lt;x&gt;\""),
            "the escaped url rides in the row anchor's href: {html}"
        );
        assert!(
            html.contains(">a &lt; B &amp; C &quot;D&quot;.bin</a>"),
            "the escaped filename rides as the row anchor's label: {html}"
        );
    }

    #[test]
    fn should_present_the_empty_state_without_rows() {
        // The empty state: no entries render the empty band and no
        // download rows; the search form still rides (the search stays
        // reachable on an empty shelf — the D138/D140 shape) and no
        // delete form rides (no rows carry one — the D141 lesson: the
        // assertion rides the form/button absence, the CSS rule may
        // ride).
        let html = listing_html(&[], None);
        assert!(html.contains("NO DOWNLOADS"), "the empty band: {html}");
        assert!(
            !html.contains("class=\"download\""),
            "no download rows: {html}"
        );
        assert!(
            html.contains(&format!("action=\"{SEARCH_FORM_ACTION}\"")),
            "the search form still rides: {html}"
        );
        assert!(
            !html.contains("<form class=\"delete\"") && !html.contains("REMOVE"),
            "no delete form on the empty listing: {html}"
        );
        assert!(
            !html.contains(">RETRY</button>"),
            "no retry button on the empty listing: {html}"
        );
    }

    #[test]
    fn should_carry_the_search_form_action() {
        // The search form's action constant rides the document (the app's
        // intercept matches it — one source with the generated document;
        // the D138/D140 sibling shape).
        let html = listing_html(&[], None);
        assert!(
            html.contains(&format!("action=\"{SEARCH_FORM_ACTION}\"")),
            "the search form: {html}"
        );
        assert!(
            html.contains(&format!("name=\"{SEARCH_QUERY_FIELD}\"")),
            "the query field name: {html}"
        );
    }

    #[test]
    fn should_bake_the_query_into_the_search_input() {
        // The search state: the query rides the input's value attribute
        // (escaped), so the query survives the re-render (the D138/D140
        // shape).
        let html = listing_html(&[], Some("AB C"));
        assert!(html.contains("value=\"AB C\""), "the query value: {html}");
        // The escaping rides the attribute too.
        let html = listing_html(&[], Some("<x>&\""));
        assert!(
            html.contains("value=\"&lt;x&gt;&amp;&quot;\""),
            "the escaped query value: {html}"
        );
    }

    #[test]
    fn should_carry_a_retry_form_on_failed_rows_only() {
        // The row retry affordance (leg 147 — the D141/D144 sibling
        // shape): a failed row carries a retry form whose action rides
        // the [`RETRY_FORM_ACTION`] token followed by `:` and the row's
        // ULID id (the engine's form-data collection does not submit
        // hidden inputs — the D71 recorded limit — so the id rides the
        // action token itself), and the RETRY submit button triggers it;
        // a non-failed row carries no retry form (the browser shape —
        // retry is the failed download's affordance).
        let entries = entries_from_downloads(&[
            download_with_id(
                "01JR0000000000000000000001",
                "https://example.test/a",
                "a.bin",
                0,
            ),
            Download {
                state: DownloadState::Failed,
                ..download_with_id(
                    "01JR0000000000000000000002",
                    "https://example.test/b",
                    "b.bin",
                    86_400_000,
                )
            },
        ]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!(
                "action=\"{RETRY_FORM_ACTION}:01JR0000000000000000000002\""
            )),
            "the failed row's retry action carries its id: {html}"
        );
        assert!(
            html.contains("class=\"retry\" method=\"get\""),
            "the retry form rides: {html}"
        );
        assert!(
            html.contains(">RETRY</button>"),
            "the RETRY submit button rides: {html}"
        );
        assert!(
            !html.contains(&format!("{RETRY_FORM_ACTION}:01JR0000000000000000000001")),
            "the initiated row carries no retry form: {html}"
        );
        assert_eq!(
            html.matches(">RETRY</button>").count(),
            1,
            "one retry form on the failed row only: {html}"
        );
    }

    #[test]
    fn should_escape_the_id_in_the_retry_action() {
        // The id rides escaped like every other document-sourced string
        // (the D138 escape shape — the D141/D148 delete sibling).
        let entries = entries_from_downloads(&[Download {
            state: DownloadState::Failed,
            ..download_with_id("01JR\"<x>", "https://example.test/a", "a.bin", 0)
        }]);
        let html = listing_html(&entries, None);
        assert!(
            html.contains(&format!(
                "action=\"{RETRY_FORM_ACTION}:01JR&quot;&lt;x&gt;\""
            )),
            "the escaped id rides the retry action: {html}"
        );
    }

    #[test]
    fn should_carry_the_clear_form() {
        // The clear-all affordance (the D138 history-clear sibling
        // shape): the listing carries the clear form (the
        // [`CLEAR_FORM_ACTION`] token + the CLEAR ALL submit button) on
        // both the rows listing and the empty state (the D141 lesson:
        // the assertion rides the form/button presence).
        let entries = entries_from_downloads(&[download("https://example.test/a", "a.bin", 0)]);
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
        // The row delete affordance (the D141 sibling shape): every
        // download row carries a delete form whose action rides the
        // [`DELETE_FORM_ACTION`] token followed by `:` and the row's
        // ULID id (the engine's form-data collection does not submit
        // hidden inputs — the D71 recorded limit — so the id rides the
        // action token itself), and the REMOVE submit button triggers
        // it.
        let entries = entries_from_downloads(&[
            download_with_id(
                "01JR0000000000000000000001",
                "https://example.test/a",
                "a.bin",
                0,
            ),
            download_with_id(
                "01JR0000000000000000000002",
                "https://example.test/b",
                "b.bin",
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
        let entries = entries_from_downloads(&[download_with_id(
            "01JR\"<x>",
            "https://example.test/a",
            "a.bin",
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
}
