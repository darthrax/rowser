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
