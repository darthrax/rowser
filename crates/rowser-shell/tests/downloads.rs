//! The download transfer's file-write boundary (leg 144 — the download
//! transfer v0): the unit tests stay FS-free (AGENTS.md), so the write
//! path rides the crate's integration test — the D77/D142 persistence-
//! test precedent (a unique temp path per test run; Drop cleans up on
//! unwind too). The canned connector serves raw response bytes (the
//! D66 mock shape); the store is in-memory.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rowser_net::{Client, Connector, CookieJar, NetError, Request, Url};
use rowser_shell::DownloadError;
use rowser_storage::{DownloadState, Storage};

/// A unique temp directory per test run (pid + counter — no tempfile
/// dependency; the D77 persistence-test precedent).
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "rowser-shell-downloads-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ))
}

/// Removes the temp directory when the test ends (Drop runs on unwind
/// too).
struct TempDownloadsDir(PathBuf);

impl TempDownloadsDir {
    fn new(tag: &str) -> Self {
        Self(temp_dir(tag))
    }
}

impl Drop for TempDownloadsDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A canned-response connector (the D66 mock shape): one raw response
/// for every request (the transfer drives a single GET).
struct CannedConnector {
    response: Mutex<Vec<u8>>,
    calls: Mutex<Vec<Request>>,
}

impl CannedConnector {
    fn new(response: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            response: Mutex::new(response),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn call_count(&self) -> usize {
        self.calls
            .lock()
            .expect("the recorder is not poisoned")
            .len()
    }
}

impl Connector for CannedConnector {
    fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError> {
        self.calls
            .lock()
            .expect("the recorder is not poisoned")
            .push(request.clone());
        Ok(self
            .response
            .lock()
            .expect("the response mutex is not poisoned")
            .clone())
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

#[test]
fn should_write_the_body_and_record_the_completed_row() {
    // The success path: a binary body (non-UTF-8 bytes — the raw-bytes
    // posture: no UTF-8 gate, unlike the navigation surface's document
    // decode) lands under the URL's basename; the row rides Completed
    // with the byte counts + the wall time.
    let dir = TempDownloadsDir::new("completed");
    let body = b"\x89PNG\r\n\x1a\n\x00\x01\x02\x03binary tail".to_vec();
    let connector = CannedConnector::new(response(200, "OK", &[], &body));
    let mut client = Client::new(connector.clone(), CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/report.bin").expect("parses");

    let id =
        rowser_shell::initiate_download(&mut client, &store, dir.0.as_path(), &url, None, 1_000)
            .expect("the transfer completes");

    assert_eq!(connector.call_count(), 1, "exactly one GET rides");
    let written = std::fs::read(dir.0.join("report.bin")).expect("the file rides the basename");
    assert_eq!(written, body, "the raw body bytes land whole");

    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].id, id);
    assert_eq!(downloads[0].state, DownloadState::Completed);
    assert_eq!(downloads[0].bytes_received, body.len() as u64);
    assert_eq!(downloads[0].total_bytes, Some(body.len() as u64));
    assert_eq!(downloads[0].completed_at_ms, Some(1_000));
    assert_eq!(downloads[0].url, "https://dl.test/files/report.bin");
    assert_eq!(downloads[0].filename, "report.bin");
}

#[test]
fn should_write_the_suggested_filename_with_its_spaces() {
    // The suggestion (the `<a download>` value) wins — inner spaces ride
    // (the M14 sanitization keeps them).
    let dir = TempDownloadsDir::new("suggested");
    let connector = CannedConnector::new(response(200, "OK", &[], b"data"));
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/other.bin").expect("parses");

    rowser_shell::initiate_download(
        &mut client,
        &store,
        dir.0.as_path(),
        &url,
        Some("my report.pdf"),
        2_000,
    )
    .expect("the transfer completes");

    assert!(
        dir.0.join("my report.pdf").is_file(),
        "the suggested name rides the file"
    );
    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads[0].filename, "my report.pdf");
}

#[test]
fn should_fall_back_to_the_fixed_name_when_the_url_yields_no_segment() {
    // A path-less URL (the empty basename) lands under the fixed
    // fallback name.
    let dir = TempDownloadsDir::new("fallback");
    let connector = CannedConnector::new(response(200, "OK", &[], b"x"));
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test").expect("parses");

    rowser_shell::initiate_download(&mut client, &store, dir.0.as_path(), &url, None, 3_000)
        .expect("the transfer completes");

    assert!(
        dir.0.join("download").is_file(),
        "the fixed name rides the file"
    );
    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads[0].filename, "download");
}

#[test]
fn should_record_a_failed_row_when_the_directory_cannot_be_created() {
    // The write-failure path: a downloads directory under an existing
    // file can never be created — the row rides Failed + the write error
    // reports (the shelf shows the failure).
    let blocker = TempDownloadsDir::new("blocker-file");
    std::fs::create_dir_all(&blocker.0).expect("the blocker directory creates");
    let blocker_file = blocker.0.join("not-a-dir");
    std::fs::write(&blocker_file, b"x").expect("the blocker file writes");
    let dir = blocker_file.join("sub");

    let connector = CannedConnector::new(response(200, "OK", &[], b"data"));
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/x.bin").expect("parses");

    let err =
        rowser_shell::initiate_download(&mut client, &store, dir.as_path(), &url, None, 4_000)
            .expect_err("the uncreatable directory must report");
    assert!(
        matches!(err, DownloadError::Write(_)),
        "the write error rides the Write variant: {err}"
    );

    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].state, DownloadState::Failed);
    assert_eq!(downloads[0].completed_at_ms, Some(4_000));
}

#[test]
fn should_record_the_indeterminate_progress_when_no_content_length_rides() {
    // A response without `Content-Length` records `None` (the
    // indeterminate progress shape — the D149 display rides it).
    let dir = TempDownloadsDir::new("indeterminate");
    let mut raw = b"HTTP/1.1 200 OK\r\n".to_vec();
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(b"payload without a length head");
    let connector = CannedConnector::new(raw);
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/x.bin").expect("parses");

    rowser_shell::initiate_download(&mut client, &store, dir.0.as_path(), &url, None, 5_000)
        .expect("the transfer completes");

    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads[0].state, DownloadState::Completed);
    assert_eq!(downloads[0].total_bytes, None, "no declared total rides");
    assert_eq!(
        downloads[0].bytes_received, 29,
        "the read-until-close body rides whole"
    );
}

#[test]
fn should_write_the_content_disposition_filename_and_record_it() {
    // The server's `Content-Disposition` filename rides when the page
    // carries no `<a download>` suggestion (D154 — the server's hint is
    // the middle tier): the file lands under the header's name + the row
    // is corrected to it (the URL basename does not ride alongside).
    let dir = TempDownloadsDir::new("content-disposition");
    let connector = CannedConnector::new(response(
        200,
        "OK",
        &[(
            "Content-Disposition",
            "attachment; filename=\"server-name.bin\"",
        )],
        b"data",
    ));
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/report.bin").expect("parses");

    rowser_shell::initiate_download(&mut client, &store, dir.0.as_path(), &url, None, 6_000)
        .expect("the transfer completes");

    assert!(
        dir.0.join("server-name.bin").is_file(),
        "the Content-Disposition name rides the file"
    );
    assert!(
        !dir.0.join("report.bin").exists(),
        "the URL basename does not ride alongside"
    );
    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads.len(), 1);
    assert_eq!(
        downloads[0].filename, "server-name.bin",
        "the row is corrected to the effective name"
    );
    assert_eq!(downloads[0].state, DownloadState::Completed);
}

#[test]
fn should_prefer_the_suggestion_over_the_content_disposition_filename() {
    // The `<a download>` suggestion is the page's explicit intent — it
    // wins over the server's `Content-Disposition` hint (D154).
    let dir = TempDownloadsDir::new("suggested-beats-cd");
    let connector = CannedConnector::new(response(
        200,
        "OK",
        &[("Content-Disposition", "attachment; filename=\"server.bin\"")],
        b"data",
    ));
    let mut client = Client::new(connector, CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/report.bin").expect("parses");

    rowser_shell::initiate_download(
        &mut client,
        &store,
        dir.0.as_path(),
        &url,
        Some("mine.pdf"),
        7_000,
    )
    .expect("the transfer completes");

    assert!(
        dir.0.join("mine.pdf").is_file(),
        "the suggested name rides the file"
    );
    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads[0].filename, "mine.pdf");
}

#[test]
fn should_retry_a_failed_download_and_complete_it() {
    // The retry's success path (leg 147 — C6's "retry"): the failed row
    // resets + re-drives; the body lands under the row's filename (the
    // row's label stays stable — the suggestion rides the retry) + the
    // row records Completed with the byte counts + the wall time.
    let dir = TempDownloadsDir::new("retry");
    let connector = CannedConnector::new(response(200, "OK", &[], b"retried"));
    let mut client = Client::new(connector.clone(), CookieJar::new());
    let store = Storage::open_in_memory().expect("the in-memory store opens");
    let url = Url::parse("https://dl.test/files/retry.bin").expect("parses");
    let id = store
        .add_download(&url.to_string(), "retry.bin", 1_000)
        .expect("the row adds");
    store
        .update_download(&id, DownloadState::Failed, 512, Some(1024), Some(2_000))
        .expect("the failed row records");

    rowser_shell::retry_download(
        &mut client,
        &store,
        dir.0.as_path(),
        &id,
        &url,
        Some("retry.bin"),
        3_000,
    )
    .expect("the retry completes");

    assert_eq!(connector.call_count(), 1, "exactly one GET rides");
    let written = std::fs::read(dir.0.join("retry.bin")).expect("the file rides the row's name");
    assert_eq!(written, b"retried", "the raw body bytes land whole");
    let downloads = store.downloads(10).expect("the read succeeds");
    assert_eq!(downloads.len(), 1, "the retry re-drives the same row");
    assert_eq!(downloads[0].state, DownloadState::Completed);
    assert_eq!(downloads[0].bytes_received, 7);
    assert_eq!(downloads[0].total_bytes, Some(7));
    assert_eq!(downloads[0].completed_at_ms, Some(3_000));
    assert_eq!(downloads[0].filename, "retry.bin");
}
