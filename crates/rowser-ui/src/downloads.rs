//! The download shelf listing's display layer (leg 136, D143 —
//! features.md C6's listing half): the pure formatting/mapping surface
//! the windowed download shelf page rides. It maps the D142 download
//! store's rows ([`Download`]) onto the document the windowed
//! presentation builds — the state labels, the progress text, the UTC
//! timestamp formatting, and the escaped listing HTML (the rows + the
//! empty state).
//!
//! The layer stays pure (the D86/D88/D138 pure-helper precedent): the
//! store's rows in, strings out — no store handle, no FS/IO, no windowed
//! types. The timestamp formatting rides the D138 `format_visit_time`
//! (the epoch-milliseconds → UTC civil date-time shape is the same for
//! the download creation time). The store's limit (the listing cap)
//! rides the caller; the row cap is the presentation's concern (the app
//! wiring). The v0 shelf carries no forms — the search surface rides a
//! store search shape the D142 store does not have yet, and the per-row
//! delete rides the D141 sibling shape as a recorded refinement.
//!
//! Tests: the unit tests at the bottom drive the pure functions (the
//! D138 test shape); the doctest rides the listing shape.

use rowser_storage::{Download, DownloadState};

/// One download shelf row: the display shape mapped from a D142
/// [`Download`] (the fields ride as-is — the D136/D139 opaque posture
/// extends; no normalization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadEntry {
    /// The download's ULID id, as recorded (the row's future delete
    /// affordance would ride it in its action token — the D141 sibling
    /// shape; the v0 listing carries no delete form).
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
    /// The time the download reached a terminal state, when it did
    /// (rides for the future terminal surfaces — the v0 row renders the
    /// creation time only).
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

    /// The row's progress text: the known total renders
    /// `received / total bytes`; the unknown total renders the
    /// indeterminate `received bytes` (the browser's shelf shape — v0
    /// carries raw byte counts; the percentage + the human-readable
    /// units ride a recorded refinement).
    #[must_use]
    pub fn progress_text(&self) -> String {
        match self.total_bytes {
            Some(total) => format!("{} / {} bytes", self.bytes_received, total),
            None => format!("{} bytes", self.bytes_received),
        }
    }

    /// The row's formatted creation time — the D138 [`format_visit_time`]
    /// shape (the epoch-milliseconds → UTC civil date-time mapping is the
    /// same for the download creation time).
    #[must_use]
    pub fn time_text(&self) -> String {
        crate::history::format_visit_time(self.created_at_ms)
    }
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
/// - one row per entry — the filename line, the state label, the
///   progress text, the source-url line, and the formatted time — or the
///   empty-state band when there are none.
///
/// The v0 shelf carries no forms (the store carries no search surface
/// yet; the per-row delete rides the D141 sibling shape as a recorded
/// refinement). The filename, the url, and the state ride escaped (the
/// `&`/`<`/`>`/`"` character references — the tokenizer decodes them
/// back at parse time, so the parsed text carries the source
/// characters).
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
/// let entries = rowser_ui::downloads::entries_from_downloads(&[download]);
/// let html = rowser_ui::downloads::listing_html(&entries);
/// assert!(html.contains("<p class=\"file\">file.bin</p>"));
/// assert!(html.contains("<p class=\"state\">COMPLETED</p>"));
/// assert!(html.contains("<p class=\"progress\">1024 / 1024 bytes</p>"));
/// assert!(html.contains("2025-01-01 00:00:00"));
/// ```
#[must_use]
pub fn listing_html(entries: &[DownloadEntry]) -> String {
    let mut rows = String::new();
    if entries.is_empty() {
        rows.push_str("  <div class=\"empty\">\n");
        rows.push_str("    <p>NO DOWNLOADS</p>\n");
        rows.push_str("  </div>\n");
    } else {
        for entry in entries {
            rows.push_str("  <div class=\"download\">\n");
            rows.push_str(&format!(
                "    <p class=\"file\">{}</p>\n",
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
            rows.push_str("  </div>\n");
        }
    }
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
  .download {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }}
  .download .file {{ font-size: 16px; color: #1a237e; margin: 0 }}
  .download p {{ font-size: 12px; margin: 4px 0 0 }}
  .empty {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px }}
  .empty p {{ font-size: 14px; margin: 0 }}
</style>
</head>
<body>
<header class="site-header">
  <h1>DOWNLOADS</h1>
  <p>DOWNLOAD HISTORY</p>
</header>
<main class="content">
{rows}</main>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::{DownloadEntry, entries_from_downloads, listing_html};
    use rowser_storage::{Download, DownloadState};

    /// Builds a download with the given fields (the test fixture shape).
    fn download(url: &str, filename: &str, created_at_ms: u64) -> Download {
        Download {
            id: "01JR0000000000000000000000".to_owned(),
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
        // The progress text: the known total renders "received / total
        // bytes"; the unknown total renders the indeterminate
        // "received bytes" (the browser's shelf shape — v0 carries raw
        // byte counts, no percentage).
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
        assert_eq!(known.progress_text(), "512 / 1024 bytes");
        let unknown = DownloadEntry {
            total_bytes: None,
            ..known
        };
        assert_eq!(unknown.progress_text(), "512 bytes");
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
        // The row shape: one band per entry carrying the filename, the
        // state label, the progress text, the source url, and the
        // formatted time (the D138/D140 band shape — no anchor: the v0
        // shelf has no open affordance).
        let entries = entries_from_downloads(&[
            download("https://example.test/a", "a.bin", 0),
            download("https://example.test/b", "b.bin", 86_400_000),
        ]);
        let html = listing_html(&entries);
        assert!(
            html.contains("<p class=\"file\">a.bin</p>"),
            "the filename rides: {html}"
        );
        assert!(
            html.contains("<p class=\"state\">INITIATED</p>"),
            "the state label rides: {html}"
        );
        assert!(
            html.contains("<p class=\"progress\">0 bytes</p>"),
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
        let html = listing_html(&entries);
        assert!(
            !html.contains("<x>"),
            "the raw angle brackets never ride: {html}"
        );
        assert!(html.contains("&amp;"), "the ampersand escapes: {html}");
        assert!(html.contains("&lt;"), "the angle brackets escape: {html}");
        assert!(html.contains("&quot;"), "the quotes escape: {html}");
        assert!(
            html.contains("<p class=\"file\">a &lt; B &amp; C &quot;D&quot;.bin</p>"),
            "the escaped filename rides: {html}"
        );
    }

    #[test]
    fn should_present_the_empty_state_without_rows() {
        // The empty state: no entries render the empty band and no
        // download rows (the v0 shelf carries no forms — the search
        // surface rides the store's search shape, which the D142 store
        // does not have yet).
        let html = listing_html(&[]);
        assert!(html.contains("NO DOWNLOADS"), "the empty band: {html}");
        assert!(
            !html.contains("class=\"download\""),
            "no download rows: {html}"
        );
        assert!(
            !html.contains("<form"),
            "the v0 shelf carries no forms: {html}"
        );
    }
}
