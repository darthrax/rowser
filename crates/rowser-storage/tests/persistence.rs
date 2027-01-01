//! The persistence boundary (D77): entries written through one open
//! database survive closing it and reopening the same file — the promise
//! that makes the store worth SQLite. Filesystem by nature: the crate's
//! one integration test (AGENTS.md keeps the unit tests in-memory).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A unique temp path per test run (pid + counter — no tempfile dependency).
fn temp_path(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "rowser-storage-{tag}-{}-{}.sqlite",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ))
}

/// Removes the database file when the test ends (Drop runs on unwind too).
struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new(tag: &str) -> Self {
        Self(temp_path(tag))
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn should_persist_visits_when_reopened_from_the_same_file() {
    let db = TempDatabase::new("persist-visits");
    {
        let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database opens");
        storage
            .record_visit("https://example.test/a", "example.test", Some("A"), 1000)
            .expect("the first visit records");
        storage
            .record_visit("https://example.test/b", "example.test", None, 2000)
            .expect("the second visit records");
    }
    let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database reopens");
    let visits = storage.visits(10).expect("the listing lands");
    assert_eq!(visits.len(), 2, "both visits survive the reopen");
    assert_eq!(
        visits[0].url, "https://example.test/b",
        "the newest-first order survives the reopen"
    );
    assert_eq!(visits[0].visited_at_ms, 2000);
    assert_eq!(visits[1].visited_at_ms, 1000);
    assert_eq!(
        visits[1].title.as_deref(),
        Some("A"),
        "the title survives the reopen"
    );
}

#[test]
fn should_persist_bookmarks_when_reopened_from_the_same_file() {
    // The D139 bookmark store's persistence boundary: bookmarks written
    // through one open database survive closing it and reopening the same
    // file — the v3 schema's `bookmarks` table rides the same ladder.
    let db = TempDatabase::new("persist-bookmarks");
    {
        let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database opens");
        storage
            .add_bookmark("https://example.test/a", Some("A"), 1000)
            .expect("the first bookmark adds");
        storage
            .add_bookmark("https://example.test/b", None, 2000)
            .expect("the second bookmark adds");
    }
    let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database reopens");
    let bookmarks = storage.bookmarks(10).expect("the listing lands");
    assert_eq!(bookmarks.len(), 2, "both bookmarks survive the reopen");
    assert_eq!(
        bookmarks[0].url, "https://example.test/b",
        "the newest-first order survives the reopen"
    );
    assert_eq!(bookmarks[0].created_at_ms, 2000);
    assert_eq!(bookmarks[1].created_at_ms, 1000);
    assert_eq!(
        bookmarks[1].title.as_deref(),
        Some("A"),
        "the title survives the reopen"
    );
}

#[test]
fn should_persist_downloads_when_reopened_from_the_same_file() {
    // The D142 download store's persistence boundary: downloads written
    // through one open database survive closing it and reopening the same
    // file — the v4 schema's `downloads` table rides the same ladder.
    let db = TempDatabase::new("persist-downloads");
    {
        let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database opens");
        let first = storage
            .add_download("https://example.test/a", "a", 1000)
            .expect("the first download adds");
        storage
            .add_download("https://example.test/b", "b", 2000)
            .expect("the second download adds");
        storage
            .update_download(
                &first,
                rowser_storage::DownloadState::Completed,
                100,
                Some(100),
                Some(1500),
            )
            .expect("the completion records");
    }
    let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database reopens");
    let downloads = storage.downloads(10).expect("the listing lands");
    assert_eq!(downloads.len(), 2, "both downloads survive the reopen");
    assert_eq!(
        downloads[0].filename, "b",
        "the newest-first order survives the reopen"
    );
    assert_eq!(downloads[0].created_at_ms, 2000);
    assert_eq!(downloads[1].created_at_ms, 1000);
    assert_eq!(
        downloads[1].state,
        rowser_storage::DownloadState::Completed,
        "the completed state survives the reopen"
    );
    assert_eq!(downloads[1].bytes_received, 100);
    assert_eq!(downloads[1].total_bytes, Some(100));
    assert_eq!(downloads[1].completed_at_ms, Some(1500));
}

#[test]
fn should_persist_entries_when_reopened_from_the_same_file() {
    let db = TempDatabase::new("persist");
    {
        let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database opens");
        storage
            .set("https://example.test", "a", "1")
            .expect("the write lands");
        storage
            .set("https://example.test", "b", "2")
            .expect("the write lands");
        storage
            .set("https://other.test", "a", "x")
            .expect("the write lands");
    }
    let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database reopens");
    assert_eq!(
        storage
            .get("https://example.test", "a")
            .expect("the read lands"),
        Some("1".to_owned()),
        "the entry survives the reopen"
    );
    assert_eq!(
        storage
            .get("https://other.test", "a")
            .expect("the read lands"),
        Some("x".to_owned()),
        "the other origin's entry survives too"
    );
    assert_eq!(
        storage
            .keys("https://example.test")
            .expect("the key listing lands"),
        vec!["a".to_owned(), "b".to_owned()],
        "the insertion order survives the reopen"
    );
    assert_eq!(
        storage.len("https://other.test").expect("the length lands"),
        1
    );
}

#[test]
fn should_persist_settings_when_reopened_from_the_same_file() {
    // The D160 settings store's persistence boundary: settings written
    // through one open database survive closing it and reopening the
    // same file — the v5 schema's `settings` table rides the same ladder.
    let db = TempDatabase::new("persist-settings");
    {
        let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database opens");
        storage
            .set_setting("search_engine", "https://search.test/?q=")
            .expect("the first write lands");
        storage
            .set_setting("theme", "dark")
            .expect("the second write lands");
    }
    let storage = rowser_storage::Storage::open(db.0.as_path()).expect("the database reopens");
    assert_eq!(
        storage
            .get_setting("search_engine")
            .expect("the read lands")
            .as_deref(),
        Some("https://search.test/?q="),
        "the first setting survives the reopen"
    );
    assert_eq!(
        storage
            .get_setting("theme")
            .expect("the read lands")
            .as_deref(),
        Some("dark"),
        "the second setting survives the reopen"
    );
}
