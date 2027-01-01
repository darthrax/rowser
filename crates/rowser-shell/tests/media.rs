//! The media resource loader's `file:` read boundary (leg 162): the
//! unit tests stay FS-free (AGENTS.md), so the read path rides the
//! crate's integration test — the D77/D142/D152 persistence-test
//! precedent (a unique temp path per test run; Drop cleans up on unwind
//! too).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rowser_media::source::MediaSource;
use rowser_net::{Client, Connector, CookieJar, NetError, Request, Url};
use rowser_shell::{MediaLoadError, load_media_resource};

/// A unique temp file path per test run (pid + counter — no tempfile
/// dependency; the D77/D152 persistence-test precedent).
fn temp_file(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "rowser-shell-media-{tag}-{}-{}.bin",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ))
}

/// Removes the temp file when the test ends (Drop runs on unwind too).
struct TempFile(PathBuf);

impl TempFile {
    fn new(tag: &str) -> Self {
        Self(temp_file(tag))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn client() -> Client {
    // The file path never touches the connector — an empty client is the
    // shape (no canned responses exist to serve).
    Client::new(std::sync::Arc::new(NeverConnector), CookieJar::new())
}

/// A connector that never serves (the file path must never reach it).
struct NeverConnector;

impl Connector for NeverConnector {
    fn exchange(&self, _request: &Request) -> Result<Vec<u8>, NetError> {
        unreachable!("the file path must never reach the connector")
    }
}

#[test]
fn should_load_file_url_resource() {
    let file = TempFile::new("load");
    std::fs::write(&file.0, b"FILE-TONE").expect("temp file writes");

    let source = MediaSource::parse(&format!("file://localhost{}", file.0.to_string_lossy()))
        .expect("file source parses");
    let resource =
        load_media_resource(&source, None, Some(&mut client()), 0).expect("file url loads");

    assert_eq!(resource.bytes, b"FILE-TONE");
    assert_eq!(resource.media_type, None);
}

#[test]
fn should_fail_when_file_read_fails() {
    let missing = temp_file("missing");
    let source = MediaSource::parse(&format!("file://localhost{}", missing.to_string_lossy()))
        .expect("file source parses");
    let error = load_media_resource(&source, None, Some(&mut client()), 0)
        .expect_err("a missing file fails");
    assert!(matches!(error, MediaLoadError::FileRead(_)));
}

#[test]
fn should_resolve_relative_file_source_against_file_base() {
    let file = TempFile::new("relative");
    std::fs::write(&file.0, b"REL-TONE").expect("temp file writes");

    let base = Url::parse(&format!(
        "file://localhost{}/",
        file.0.parent().unwrap().to_string_lossy()
    ))
    .expect("base parses");
    let source = MediaSource::parse(&file.0.file_name().unwrap().to_string_lossy())
        .expect("relative source parses");
    let resource = load_media_resource(&source, Some(&base), Some(&mut client()), 0)
        .expect("relative file source loads");

    assert_eq!(resource.bytes, b"REL-TONE");
}
