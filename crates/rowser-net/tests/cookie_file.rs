//! The cookie-file persistence boundary (leg 72, D80): a jar saved
//! through the file survives a reload — the promise that makes cookie
//! disk persistence worth the file. Filesystem by nature: this is the
//! crate's integration boundary (AGENTS.md keeps the unit tests pure —
//! the format's pure half lives in `cookies.rs`; the rowser-storage
//! persistence-test precedent shapes the temp path).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A unique temp path per test run (pid + counter — no tempfile
/// dependency).
fn temp_path(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "rowser-net-{tag}-{}-{}.txt",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ))
}

/// Removes the cookie file when the test ends (Drop runs on unwind too;
/// a missing file is not an error — the "missing" test never creates one).
struct TempFile(PathBuf);

impl TempFile {
    fn new(tag: &str) -> Self {
        Self(temp_path(tag))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn should_round_trip_cookies_through_a_cookie_file() {
    let file = TempFile::new("roundtrip");
    let mut jar = rowser_net::CookieJar::new();
    // Two persistent cookies (one domain-scoped, one path-scoped) and one
    // session cookie — the session cookie stays memory-only (D80).
    jar.insert(
        "a.test",
        rowser_net::parse_set_cookie("p=1; Max-Age=100", 1_000).expect("parses"),
    );
    jar.insert(
        "a.test",
        rowser_net::parse_set_cookie("d=2; Domain=a.test; Path=/docs; Max-Age=100; Secure", 1_000)
            .expect("parses"),
    );
    jar.insert(
        "a.test",
        rowser_net::parse_set_cookie("sess=3", 1_000).expect("parses"),
    );
    jar.save_to_file(file.0.as_path()).expect("the save lands");

    let reloaded = rowser_net::CookieJar::load_from_file(file.0.as_path()).expect("the load lands");
    assert_eq!(
        reloaded.revision(),
        2,
        "the session cookie stayed memory-only — only the two persistent cookies reload"
    );
    // Outgoing order: the longer path ("/docs") first, then the root path
    // — the jar's insertion-order contract survives the file.
    let url = rowser_net::Url::parse("https://a.test/docs").expect("parses");
    assert_eq!(
        reloaded.header(&url, 2_000).as_deref(),
        Some("d=2; p=1"),
        "the reloaded jar serializes the same header (secure cookie rides https)"
    );
    // The secure policy survives the file: the http URL drops the
    // Secure cookie and keeps the plain one.
    let http_url = rowser_net::Url::parse("http://a.test/docs").expect("parses");
    assert_eq!(reloaded.header(&http_url, 2_000).as_deref(), Some("p=1"));
}

#[test]
fn should_load_a_missing_cookie_file_as_an_empty_jar() {
    // A missing file is the normal first-run shape (D80): an empty jar,
    // not an error.
    let file = TempFile::new("missing");
    let jar = rowser_net::CookieJar::load_from_file(file.0.as_path())
        .expect("a missing file is the first-run shape");
    assert_eq!(jar.revision(), 0);
    assert!(
        jar.header(
            &rowser_net::Url::parse("http://a.test/").expect("parses"),
            0
        )
        .is_none()
    );
}
