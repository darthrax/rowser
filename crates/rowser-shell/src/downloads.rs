//! The download manager's producer layer (leg 144 — the download transfer
//! v0, features.md C6/M14): the safe-filename handling (M14) + the
//! transfer driving over the net stack's raw fetch.
//!
//! The plan's crate map reserves downloads for the shell ("browser
//! behavior: navigation, history, downloads, sessions, permissions"); the
//! D142 download store stays the thin data layer and this module is its
//! first producer consumer — the consumer owns the state machine (the
//! D142 posture): [`initiate_download`] records the Initiated row, drives
//! the transfer, and writes the terminal state. The transfer is a
//! single-shot raw GET over [`Client::fetch`] (the D66 shape — cookies
//! attach from the jar inside the fetch; the body rides as raw bytes —
//! no UTF-8 gate, unlike the navigation surface's document decode).
//!
//! The file name rides the D154 precedence ladder: the `<a download>`
//! suggestion wins, the response's `Content-Disposition` filename is the
//! middle tier, the URL's last path segment is the fallback — and the
//! sanitization (M14) strips path separators, C0 controls + DEL, and the
//! Windows-illegal punctuation, rejects `.`/`..`, caps the length, and
//! falls back to a fixed name when nothing usable remains.
//!
//! Pause/resume ride recorded refinements (they need incremental
//! transfer + Range support the v0 net stack does not have); retry rides
//! [`retry_download`] (leg 147 — features.md C6's "retry"); the
//! open-containing-folder affordance rides the platform-spawn decision.
//!
//! Tests: the unit tests at the bottom are FS-free (AGENTS.md) — the
//! safe-filename table + the failure-path rows over a mock connector;
//! the file-write boundary rides the crate's integration test in
//! `tests/downloads.rs` (the D77/D142 persistence-test precedent).

use std::fmt;
use std::fs;
use std::path::Path;

use rowser_net::{Client, NetError, Request, Url};
use rowser_storage::{DownloadState, Storage, StorageError};

/// The fixed fallback file name when neither the suggestion nor the URL's
/// path yields a usable name (the browser's shape for a name-less
/// download).
const FALLBACK_FILENAME: &str = "download";

/// The file-name cap in characters (the M14 safe-filename posture — a
/// pathological suggestion never rides a path-length-bounded name whole;
/// the byte-exact + extension-preserving browser cap rides a recorded
/// refinement).
const MAX_FILENAME_CHARS: usize = 100;

/// Computes the safe download file name (M14 — features.md C6's "safe
/// filename handling"): the suggestion (the `<a download>` attribute
/// value, trimmed) wins when non-blank; otherwise the URL's last path
/// segment; the result basenames on both separators, strips C0 controls +
/// DEL + the Windows-illegal punctuation (`< > : " | ? *`), trims again,
/// rejects `.`/`..` (the directory-escape names), caps the length at
/// [`MAX_FILENAME_CHARS`], and falls back to [`FALLBACK_FILENAME`] when
/// nothing usable remains.
///
/// The URL's path rides as stored (percent-escapes keep their encoded
/// form — the percent-decoding rides a recorded refinement; rowser-net
/// carries no decoder). The name is never an absolute path and never
/// contains a separator: the write site joins it onto the downloads
/// directory.
///
/// # Examples
///
/// ```
/// use rowser_net::Url;
/// let url = Url::parse("https://example.test/files/report.bin").expect("parses");
/// assert_eq!(
///     rowser_shell::safe_download_filename(Some("my report.pdf"), &url),
///     "my report.pdf"
/// );
/// assert_eq!(
///     rowser_shell::safe_download_filename(None, &url),
///     "report.bin"
/// );
/// ```
pub fn safe_download_filename(suggested: Option<&str>, url: &Url) -> String {
    resolve_download_filename(suggested, None, url)
}

/// Resolves the effective download file name with the full precedence
/// ladder (D154): a non-blank `<a download>` suggestion wins; otherwise
/// the response's `Content-Disposition` filename (the server's hint);
/// otherwise the URL's last path segment. The winning candidate rides the
/// same [`sanitize_filename`] M14 ladder as any other (basename on both
/// separators, unsafe-character strip, trim, dot-name reject, length cap,
/// fixed fallback).
///
/// `content_disposition` is the raw `Content-Disposition` header value
/// (`None` when the response carries none or the caller has none — the
/// [`safe_download_filename`] shape); [`parse_content_disposition_filename`
/// extracts the `filename=` parameter from it.
fn resolve_download_filename(
    suggested: Option<&str>,
    content_disposition: Option<&str>,
    url: &Url,
) -> String {
    let candidate = suggested
        .map(str::trim)
        .filter(|suggested| !suggested.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            content_disposition
                .and_then(parse_content_disposition_filename)
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .or_else(|| url_path_basename(url))
        .unwrap_or_default();
    sanitize_filename(&candidate)
}

/// Extracts the `filename` parameter from a `Content-Disposition` header
/// value (D154). The parameter name matches ASCII case-insensitively; the
/// value rides quoted (`filename="x"`, inner characters verbatim) or
/// unquoted (`filename=x`, surrounding whitespace trimmed). Parameters
/// without an `=` (the disposition type, e.g. `attachment`) and other
/// parameters are skipped; the first non-empty `filename=` wins.
///
/// The RFC 5987 extended parameter (`filename*=UTF-8''...`) is a recorded
/// refinement — v0 reads the plain `filename=` only. Returns `None` when
/// no usable `filename=` rides.
fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for parameter in header.split(';') {
        let Some((name, value)) = parameter.split_once('=') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("filename") {
            continue;
        }
        let value = value.trim();
        let unquoted = if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            &value[1..value.len() - 1]
        } else {
            value
        };
        if !unquoted.is_empty() {
            return Some(unquoted.to_owned());
        }
    }
    None
}

/// The URL's last path segment (the basename) — `None` when the path ends
/// in a separator or carries none.
fn url_path_basename(url: &Url) -> Option<String> {
    url.path
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
}

/// The sanitization: basename on both separators, strip the unsafe
/// characters, trim, reject the dot names + the empty result, cap.
fn sanitize_filename(raw: &str) -> String {
    // Basename on both separators (the URL path's `/` and the Windows
    // shape's `\`) — a separator-carrying name never escapes its component.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .filter(|c| !is_unsafe_filename_char(*c))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return FALLBACK_FILENAME.to_owned();
    }
    trimmed.chars().take(MAX_FILENAME_CHARS).collect()
}

/// Whether the character never rides a safe file name: the C0 controls +
/// DEL (the control-character class — the D89 header-gate sibling) + the
/// Windows-illegal punctuation (`< > : " | ? *`; the separators `/ \`
/// never reach this gate — the basename split above already took them).
fn is_unsafe_filename_char(c: char) -> bool {
    c < '\u{20}' || c == '\u{7f}' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
}

/// Why a download transfer failed (the M14 producer taxonomy): the net
/// stack failed, the response status was not a success, the file write
/// failed, or the store failed (the row could not be recorded).
#[derive(Debug)]
pub enum DownloadError {
    /// The net stack failed (transport, codec, redirects — the D66
    /// taxonomy rides through unchanged).
    Net(NetError),
    /// The response status was outside 2xx — the body is an error
    /// document, not the file (the v0 subset: no per-status taxonomy).
    Status(u16),
    /// The downloads directory could not be created or the file could
    /// not be written.
    Write(std::io::Error),
    /// The store failed to record the row (the D77 taxonomy rides).
    Store(StorageError),
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(err) => write!(f, "the download fetch failed: {err}"),
            Self::Status(status) => {
                write!(f, "the download response status {status} is not a success")
            }
            Self::Write(err) => write!(f, "the download file write failed: {err}"),
            Self::Store(err) => write!(f, "the download record failed: {err}"),
        }
    }
}

impl std::error::Error for DownloadError {}

/// Drives one download transfer (the M14 producer spine): records the
/// Initiated row, fetches the URL as a raw GET over [`Client::fetch`]
/// (the D66 shape — cookies attach from the jar inside the fetch; the
/// body rides as raw bytes — no UTF-8 gate, unlike the navigation
/// surface's document decode), gates on a 2xx status, resolves the
/// effective file name (the D154 precedence ladder — the `<a download>`
/// suggestion, the response's `Content-Disposition` filename, the URL
/// basename — correcting the provisional row name when the header supplies
/// a different one), creates the downloads directory, writes the body
/// under it, and records the terminal state (Completed with the byte
/// counts + the wall time; Failed on any failure — the terminal-state
/// writes are best-effort: the transfer outcome rides the return value,
/// the D138 fail-open posture extends).
///
/// Returns the new row's ULID id on completion. The failure paths record
/// a Failed row before reporting (the shelf shows the failure — the D142
/// state machine's consumer is this function); an [`DownloadError::Store`]
/// from the Initiated write aborts before the fetch (no row, no
/// transfer — the shelf is the record: no row, no invisible download).
///
/// The transfer body rides [`drive_transfer`] (the shared body with
/// [`retry_download`]). Pause/resume ride recorded refinements (they need
/// incremental transfer + Range support the v0 net stack does not have);
/// retry rides [`retry_download`]; the total rides the response's
/// `Content-Length` when present (`None` — the indeterminate progress
/// shape — otherwise).
pub fn initiate_download(
    client: &mut Client,
    store: &Storage,
    downloads_dir: &Path,
    url: &Url,
    suggested: Option<&str>,
    now_ms: u64,
) -> Result<String, DownloadError> {
    let provisional = safe_download_filename(suggested, url);
    let id = store
        .add_download(&url.to_string(), &provisional, now_ms)
        .map_err(DownloadError::Store)?;
    drive_transfer(client, store, downloads_dir, &id, url, suggested, now_ms)?;
    Ok(id)
}

/// Re-drives one download transfer (leg 147 — features.md C6's
/// "retry"): drives the transfer against the existing row
/// ([`drive_transfer`]) — the terminal write is the record (the
/// D138/D142 posture: the row rides the new attempt's outcome; the
/// failed redrive's [`record_failed`] clears the stale progress). The
/// row's filename rides as the suggestion (the D154 ladder — the row's
/// label stays stable across retries).
///
/// The failure paths record a Failed row before reporting (the
/// [`initiate_download`] posture extends). No mid-drive state
/// visibility rides (the synchronous redrive's terminal write is the
/// record — the row's Initiated/Running mid-drive shapes ride the
/// async-redrive refinement; the D152 pending-state-machinery rejection
/// extends).
pub fn retry_download(
    client: &mut Client,
    store: &Storage,
    downloads_dir: &Path,
    id: &str,
    url: &Url,
    suggested: Option<&str>,
    now_ms: u64,
) -> Result<(), DownloadError> {
    drive_transfer(client, store, downloads_dir, id, url, suggested, now_ms)?;
    Ok(())
}

/// Drives one transfer against the recorded row `id` (the shared body of
/// [`initiate_download`] + [`retry_download`]): fetches the URL as a raw
/// GET over [`Client::fetch`] (the D66 shape — cookies attach from the
/// jar inside the fetch; the body rides as raw bytes — no UTF-8 gate,
/// unlike the navigation surface's document decode), gates on a 2xx
/// status, resolves the effective file name (the D154 precedence ladder
/// — the `<a download>` suggestion, the response's `Content-Disposition`
/// filename, the URL basename — correcting the provisional row name when
/// the header supplies a different one), creates the downloads
/// directory, writes the body under it, and records the terminal state
/// (Completed with the byte counts + the wall time; Failed on any
/// failure — the terminal-state writes are best-effort: the transfer
/// outcome rides the return value, the D138 fail-open posture extends).
///
/// The provisional name rides the same M14 ladder both callers compute
/// (`safe_download_filename(suggested, url)` — deterministic, so the
/// resolution stays one source).
fn drive_transfer(
    client: &mut Client,
    store: &Storage,
    downloads_dir: &Path,
    id: &str,
    url: &Url,
    suggested: Option<&str>,
    now_ms: u64,
) -> Result<(), DownloadError> {
    let provisional = safe_download_filename(suggested, url);
    let request = Request::get(url.clone());
    let response = match client.fetch(&request, now_ms) {
        Ok(response) => response,
        Err(err) => {
            record_failed(store, id, now_ms);
            return Err(DownloadError::Net(err));
        }
    };
    if !response.is_success() {
        record_failed(store, id, now_ms);
        return Err(DownloadError::Status(response.status));
    }
    let total_bytes = response
        .header("content-length")
        .and_then(|value| value.parse::<u64>().ok());
    // The response's `Content-Disposition` can supply the filename (the
    // server's hint — D154); it sits between the `<a download>` suggestion
    // and the URL basename. The effective name corrects the provisional
    // row name when it differs (best-effort — the shelf is the record).
    let filename =
        resolve_download_filename(suggested, response.header("content-disposition"), url);
    if filename != provisional {
        let _ = store.rename_download(id, &filename);
    }
    let target = downloads_dir.join(&filename);
    let write = fs::create_dir_all(downloads_dir).and_then(|()| fs::write(&target, &response.body));
    match write {
        Ok(()) => {
            // Best-effort terminal record: the file is on disk — the row
            // rides the transfer outcome either way (the D138 posture).
            let _ = store.update_download(
                id,
                DownloadState::Completed,
                response.body.len() as u64,
                total_bytes,
                Some(now_ms),
            );
            Ok(())
        }
        Err(err) => {
            record_failed(store, id, now_ms);
            Err(DownloadError::Write(err))
        }
    }
}

/// Records the Failed terminal state best-effort (the transfer outcome
/// rides the caller's [`DownloadError`]; a record failure degrades the
/// shelf row — the D138 fail-open posture extends).
fn record_failed(store: &Storage, id: &str, now_ms: u64) {
    let _ = store.update_download(id, DownloadState::Failed, 0, None, Some(now_ms));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rowser_net::{Connector, CookieJar, NetError};
    use rowser_storage::Storage;

    /// A canned-response connector (the D66 mock shape) keyed by the
    /// exact request URL; a URL absent from the map fails with a
    /// connector error (the fetch-failure test shape).
    struct MockConnector {
        responses: BTreeMap<String, Vec<u8>>,
    }

    impl MockConnector {
        fn new(responses: &[(&str, Vec<u8>)]) -> Arc<Self> {
            Arc::new(Self {
                responses: responses
                    .iter()
                    .map(|(url, body)| ((*url).to_string(), body.clone()))
                    .collect(),
            })
        }
    }

    impl Connector for MockConnector {
        fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError> {
            self.responses
                .get(&request.url.to_string())
                .cloned()
                .ok_or_else(|| {
                    NetError::Connector(format!("no canned response for {}", request.url))
                })
        }
    }

    /// Builds one raw HTTP response: the status line + headers + a
    /// `Content-Length` head + the body (the D66 mock shape).
    fn response(status: u16, reason: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
        for (name, value) in extra {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out
    }

    fn client_for(connector: Arc<MockConnector>) -> Client {
        Client::new(connector, CookieJar::new())
    }

    // --- the safe-filename table (M14) ---------------------------------

    #[test]
    fn should_prefer_the_suggested_filename_over_the_url_basename() {
        let url = Url::parse("https://example.test/files/report.bin").expect("parses");
        assert_eq!(
            safe_download_filename(Some("suggested.txt"), &url),
            "suggested.txt",
            "the suggestion (the <a download> value) wins"
        );
    }

    #[test]
    fn should_fall_back_to_the_url_basename_when_the_suggestion_is_blank() {
        let url = Url::parse("https://example.test/files/report.bin").expect("parses");
        assert_eq!(
            safe_download_filename(Some(""), &url),
            "report.bin",
            "an empty suggestion falls through to the URL basename"
        );
        assert_eq!(
            safe_download_filename(Some("   "), &url),
            "report.bin",
            "a whitespace-only suggestion falls through (trimmed)"
        );
        assert_eq!(
            safe_download_filename(None, &url),
            "report.bin",
            "no suggestion rides the URL basename"
        );
    }

    #[test]
    fn should_fall_back_to_the_fixed_name_when_the_url_path_yields_no_segment() {
        let trailing = Url::parse("https://example.test/files/").expect("parses");
        assert_eq!(
            safe_download_filename(None, &trailing),
            FALLBACK_FILENAME,
            "a trailing slash leaves no basename segment"
        );
        let bare = Url::parse("https://example.test").expect("parses");
        assert_eq!(
            safe_download_filename(None, &bare),
            FALLBACK_FILENAME,
            "a path-less URL leaves no basename segment"
        );
    }

    #[test]
    fn should_basename_a_separator_carrying_suggestion() {
        let url = Url::parse("https://example.test/f").expect("parses");
        assert_eq!(
            safe_download_filename(Some("sub/name.txt"), &url),
            "name.txt",
            "the forward separator basenames the suggestion"
        );
        assert_eq!(
            safe_download_filename(Some("sub\\name.txt"), &url),
            "name.txt",
            "the backslash separator basenames the suggestion too"
        );
    }

    #[test]
    fn should_strip_control_and_windows_illegal_characters() {
        let url = Url::parse("https://example.test/f").expect("parses");
        assert_eq!(
            safe_download_filename(Some("re\u{0}port\u{1}\u{7f}.bin"), &url),
            "report.bin",
            "C0 controls + DEL strip out"
        );
        assert_eq!(
            safe_download_filename(Some("a<b>c:d\"e|f?g*h.bin"), &url),
            "abcdefgh.bin",
            "the Windows-illegal punctuation strips out"
        );
    }

    #[test]
    fn should_reject_dot_names_and_cap_the_length() {
        let url = Url::parse("https://example.test/f").expect("parses");
        assert_eq!(
            safe_download_filename(Some("."), &url),
            FALLBACK_FILENAME,
            "the dot name never escapes the directory"
        );
        assert_eq!(
            safe_download_filename(Some(".."), &url),
            FALLBACK_FILENAME,
            "the double-dot name never escapes the directory"
        );
        let long = "x".repeat(150);
        let capped = safe_download_filename(Some(&long), &url);
        assert_eq!(
            capped.chars().count(),
            MAX_FILENAME_CHARS,
            "the cap truncates"
        );
        assert!(capped.chars().all(|c| c == 'x'));
    }

    #[test]
    fn should_keep_inner_spaces_and_case() {
        let url = Url::parse("https://example.test/f").expect("parses");
        assert_eq!(
            safe_download_filename(Some("  My Report .PDF  "), &url),
            "My Report .PDF",
            "the surrounding whitespace trims; the inner spaces + case ride"
        );
    }

    // --- the transfer driving (the failure paths — FS-free) -------------

    #[test]
    fn should_record_a_failed_row_and_report_when_the_fetch_fails() {
        let store = Storage::open_in_memory().expect("the in-memory store opens");
        let mut client = client_for(MockConnector::new(&[]));
        let url = Url::parse("https://dl.test/missing.bin").expect("parses");
        let err = initiate_download(
            &mut client,
            &store,
            Path::new("/never/written"),
            &url,
            None,
            1_000,
        )
        .expect_err("the connector failure must report");
        assert!(
            matches!(err, DownloadError::Net(_)),
            "the fetch failure rides the Net variant: {err}"
        );
        let downloads = store.downloads(10).expect("the read succeeds");
        assert_eq!(downloads.len(), 1, "the Initiated row rides");
        assert_eq!(downloads[0].state, DownloadState::Failed);
        assert_eq!(downloads[0].completed_at_ms, Some(1_000));
        assert_eq!(downloads[0].filename, "missing.bin");
    }

    #[test]
    fn should_record_a_failed_row_and_report_for_a_non_success_status() {
        let store = Storage::open_in_memory().expect("the in-memory store opens");
        let mut client = client_for(MockConnector::new(&[(
            "https://dl.test/gone.bin",
            response(404, "Not Found", &[], b"nope"),
        )]));
        let url = Url::parse("https://dl.test/gone.bin").expect("parses");
        let err = initiate_download(
            &mut client,
            &store,
            Path::new("/never/written"),
            &url,
            Some("gone.bin"),
            2_000,
        )
        .expect_err("the 404 must report");
        assert!(
            matches!(err, DownloadError::Status(404)),
            "the status rides the Status variant: {err}"
        );
        let downloads = store.downloads(10).expect("the read succeeds");
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].state, DownloadState::Failed);
        assert_eq!(downloads[0].completed_at_ms, Some(2_000));
    }

    // --- the retry re-drive (leg 147 — C6's "retry") --------------------

    #[test]
    fn should_redrive_the_existing_row_when_retry_download() {
        // The retry re-drives (leg 147): the transfer drives against the
        // existing row (no second row rides); the fetch failure
        // re-records the terminal Failed state — the record_failed
        // posture clears the stale progress (the bytes/total clear, the
        // terminal time re-records, the creation time stays). The
        // discrimination: a no-op retry would leave the seeded progress
        // (512/1024/2000) on the row.
        let store = Storage::open_in_memory().expect("the in-memory store opens");
        let url = Url::parse("https://dl.test/missing.bin").expect("parses");
        let id = store
            .add_download(&url.to_string(), "missing.bin", 1_000)
            .expect("the row adds");
        store
            .update_download(&id, DownloadState::Failed, 512, Some(1024), Some(2_000))
            .expect("the failed row records");
        let mut client = client_for(MockConnector::new(&[]));
        let err = retry_download(
            &mut client,
            &store,
            Path::new("/never/written"),
            &id,
            &url,
            Some("missing.bin"),
            3_000,
        )
        .expect_err("the connector failure must report");
        assert!(
            matches!(err, DownloadError::Net(_)),
            "the fetch failure rides the Net variant: {err}"
        );
        let downloads = store.downloads(10).expect("the read succeeds");
        assert_eq!(
            downloads.len(),
            1,
            "the retry re-drives, it does not re-add"
        );
        assert_eq!(downloads[0].state, DownloadState::Failed);
        assert_eq!(
            downloads[0].bytes_received, 0,
            "the redrive clears the stale progress"
        );
        assert_eq!(downloads[0].total_bytes, None, "the stale total clears");
        assert_eq!(
            downloads[0].completed_at_ms,
            Some(3_000),
            "the redrive records the terminal time"
        );
        assert_eq!(downloads[0].created_at_ms, 1_000, "the creation time stays");
    }

    #[test]
    fn should_keep_the_row_filename_when_the_retry_suggestion_wins() {
        // The row's filename rides the retry's suggestion (the D154
        // ladder — the suggestion wins): the row's label stays stable
        // across retries even when the server's Content-Disposition
        // names another. The write fails (no directory) so the terminal
        // row records Failed — but the rename decision already rode (the
        // suggestion beat the header: no rename).
        let store = Storage::open_in_memory().expect("the in-memory store opens");
        let url = Url::parse("https://dl.test/gone.bin").expect("parses");
        let id = store
            .add_download(&url.to_string(), "mine.bin", 1_000)
            .expect("the row adds");
        store
            .update_download(&id, DownloadState::Failed, 0, None, Some(2_000))
            .expect("the failed row records");
        let mut client = client_for(MockConnector::new(&[(
            "https://dl.test/gone.bin",
            response(
                200,
                "OK",
                &[("Content-Disposition", "attachment; filename=\"server.bin\"")],
                b"data",
            ),
        )]));
        let err = retry_download(
            &mut client,
            &store,
            Path::new("/never/written"),
            &id,
            &url,
            Some("mine.bin"),
            3_000,
        )
        .expect_err("the write failure must report");
        assert!(
            matches!(err, DownloadError::Write(_)),
            "the write failure rides the Write variant: {err}"
        );
        let downloads = store.downloads(10).expect("the read succeeds");
        assert_eq!(
            downloads[0].filename, "mine.bin",
            "the row's label stays (the suggestion wins over the header)"
        );
        assert_eq!(downloads[0].state, DownloadState::Failed);
    }

    #[test]
    fn should_ride_the_ladder_when_the_retry_carries_no_suggestion() {
        // No suggestion rides: the ladder re-resolves (the
        // Content-Disposition tier beats the URL basename — the D154
        // shape) and the row corrects to the effective name (the rename
        // precedes the write — the row rides the effective name even
        // though the write then fails).
        let store = Storage::open_in_memory().expect("the in-memory store opens");
        let url = Url::parse("https://dl.test/gone.bin").expect("parses");
        let id = store
            .add_download(&url.to_string(), "gone.bin", 1_000)
            .expect("the row adds");
        store
            .update_download(&id, DownloadState::Failed, 0, None, Some(2_000))
            .expect("the failed row records");
        let mut client = client_for(MockConnector::new(&[(
            "https://dl.test/gone.bin",
            response(
                200,
                "OK",
                &[("Content-Disposition", "attachment; filename=\"server.bin\"")],
                b"data",
            ),
        )]));
        let err = retry_download(
            &mut client,
            &store,
            Path::new("/never/written"),
            &id,
            &url,
            None,
            3_000,
        )
        .expect_err("the write failure must report");
        assert!(
            matches!(err, DownloadError::Write(_)),
            "the write failure rides the Write variant: {err}"
        );
        let downloads = store.downloads(10).expect("the read succeeds");
        assert_eq!(
            downloads[0].filename, "server.bin",
            "the Content-Disposition name corrects the row (the ladder rides)"
        );
        assert_eq!(downloads[0].state, DownloadState::Failed);
    }

    // --- the Content-Disposition filename tier (D154) -----------------

    #[test]
    fn should_parse_a_quoted_content_disposition_filename() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"report.pdf\""),
            Some("report.pdf".to_owned())
        );
    }

    #[test]
    fn should_parse_an_unquoted_content_disposition_filename() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=report.pdf"),
            Some("report.pdf".to_owned())
        );
    }

    #[test]
    fn should_ignore_other_parameters_and_the_disposition_type() {
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; charset=utf-8; filename=\"a.bin\"; size=10"
            ),
            Some("a.bin".to_owned())
        );
    }

    #[test]
    fn should_match_the_filename_parameter_case_insensitively() {
        assert_eq!(
            parse_content_disposition_filename("ATTACHMENT; FILENAME=\"x.bin\""),
            Some("x.bin".to_owned())
        );
    }

    #[test]
    fn should_return_none_without_a_usable_filename() {
        assert_eq!(parse_content_disposition_filename("attachment"), None);
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"\""),
            None
        );
        assert_eq!(parse_content_disposition_filename("inline"), None);
    }

    #[test]
    fn should_ignore_the_rfc5987_extended_parameter() {
        // The `filename*` (RFC 5987) parameter is a recorded refinement —
        // v0 reads the plain `filename=` only.
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''report%20pdf.pdf"),
            None
        );
    }

    #[test]
    fn should_prefer_the_suggestion_over_the_content_disposition_filename() {
        let url = Url::parse("https://example.test/f/report.bin").expect("parses");
        assert_eq!(
            resolve_download_filename(
                Some("mine.pdf"),
                Some("attachment; filename=\"server.bin\""),
                &url
            ),
            "mine.pdf",
            "the <a download> suggestion wins over the Content-Disposition name"
        );
    }

    #[test]
    fn should_prefer_the_content_disposition_filename_over_the_url_basename() {
        let url = Url::parse("https://example.test/f/report.bin").expect("parses");
        assert_eq!(
            resolve_download_filename(None, Some("attachment; filename=\"server.bin\""), &url),
            "server.bin",
            "the Content-Disposition name beats the URL basename"
        );
    }

    #[test]
    fn should_fall_back_to_the_url_basename_without_a_content_disposition_filename() {
        let url = Url::parse("https://example.test/f/report.bin").expect("parses");
        assert_eq!(
            resolve_download_filename(None, Some("attachment"), &url),
            "report.bin",
            "a filename-less Content-Disposition falls through to the URL basename"
        );
        assert_eq!(
            resolve_download_filename(None, None, &url),
            "report.bin",
            "no Content-Disposition rides the URL basename"
        );
    }

    #[test]
    fn should_sanitize_the_content_disposition_filename() {
        let url = Url::parse("https://example.test/f").expect("parses");
        assert_eq!(
            resolve_download_filename(
                None,
                Some("attachment; filename=\"../../etc/passwd\""),
                &url
            ),
            "passwd",
            "the Content-Disposition name basenames + sanitizes like any candidate"
        );
    }
}
