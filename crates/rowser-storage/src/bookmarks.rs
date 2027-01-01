//! The bookmark store (D139 — features.md C5's data layer): one row per
//! saved bookmark — ULID id (D10), url, the optional title, and the
//! creation time — over the v3 schema's `bookmarks` table. The
//! add/list/search/update/remove/clear surface is the data layer the
//! bookmark UI (the add affordance + the listing + the edit surface) rides;
//! folders and the bookmarks bar are optional (C5) and stand as recorded
//! refinements.
//!
//! The store stays thin (the D77/D136 posture): urls are opaque strings —
//! normalization and validation belong to the producer layer (the add
//! affordance computes them); the wall time is host-driven (the D68
//! posture — the caller passes `created_at_ms`). Bookmarks carry no site
//! key (the per-site clear is a history/settings concern — D136); a
//! bookmark is an explicit user save.
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (bookmarks survive
//! close/reopen of a file) rides the crate's integration test in
//! `tests/persistence.rs`.

use rusqlite::{Row, params};

use crate::store::query_error;
use crate::{Storage, StorageError, ulid};

/// One bookmark: the data shape the bookmark surfaces read (D139).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    /// The bookmark's ULID id (D10 — the time-sortable 26-char identifier
    /// [`Storage::add_bookmark`] generated for it).
    pub id: String,
    /// The bookmarked URL, as recorded (opaque — the store does not parse
    /// or normalize it; the producer layer owns that).
    pub url: String,
    /// The page title at bookmark time, when known (`None` when the
    /// bookmark carried none).
    pub title: Option<String>,
    /// The bookmark time in milliseconds since the Unix epoch (UTC — the
    /// host-driven wall-time shape, the D68 posture).
    pub created_at_ms: u64,
}

impl Storage {
    /// Records a bookmark of `url` (the optional `title`, at
    /// `created_at_ms` since the Unix epoch) and returns the new
    /// bookmark's ULID id (D10).
    ///
    /// Fail-closed (the D36 posture): a `created_at_ms` at or beyond the
    /// 48-bit ULID range is a [`StorageError::Id`] and stores nothing.
    /// Url validation belongs to the producer layer (the D77 posture —
    /// the store trusts its caller).
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// let id = storage
    ///     .add_bookmark("https://example.test/a", Some("A page"), 1000)
    ///     .expect("the bookmark adds");
    /// assert_eq!(id.len(), 26);
    /// ```
    pub fn add_bookmark(
        &self,
        url: &str,
        title: Option<&str>,
        created_at_ms: u64,
    ) -> Result<String, StorageError> {
        let id = ulid::generate(created_at_ms)?;
        // The generate gate caps the timestamp below 2^48, so the SQLite
        // INTEGER binding cannot overflow; the conversion still fails
        // closed rather than assume.
        let created_at = i64::try_from(created_at_ms).map_err(|error| {
            StorageError::Query(format!(
                "adding the bookmark: the timestamp is unbindable: {error}"
            ))
        })?;
        self.conn
            .execute(
                "INSERT INTO bookmarks (id, url, title, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, url, title, created_at],
            )
            .map_err(|error| query_error("adding the bookmark", error))?;
        Ok(id)
    }

    /// Lists at most `limit` bookmarks, newest-first by creation time (a
    /// same-millisecond tie reads by insertion order — the later-added
    /// bookmark is newer). A `limit` of zero lists nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .add_bookmark("https://example.test/a", Some("A"), 1000)
    ///     .expect("the first bookmark adds");
    /// storage
    ///     .add_bookmark("https://example.test/b", None, 2000)
    ///     .expect("the second bookmark adds");
    /// let bookmarks = storage.bookmarks(10).expect("the listing lands");
    /// assert_eq!(bookmarks.len(), 2);
    /// assert_eq!(bookmarks[0].url, "https://example.test/b", "newest-first");
    /// ```
    pub fn bookmarks(&self, limit: usize) -> Result<Vec<Bookmark>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "listing the bookmarks: the limit is out of range: {error}"
            ))
        })?;
        self.query_bookmarks(
            "SELECT id, url, title, created_at FROM bookmarks \
             ORDER BY created_at DESC, rowid DESC LIMIT ?1",
            params![limit],
        )
    }

    /// Lists at most `limit` bookmarks whose url or title contains `query`
    /// as a literal substring (ASCII case-insensitive — SQLite's `lower`
    /// covers ASCII only; a non-ASCII case-insensitive match is a recorded
    /// refinement), newest-first like [`Storage::bookmarks`]. An empty
    /// query matches every bookmark (the browser shape).
    pub fn search_bookmarks(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Bookmark>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "searching the bookmarks: the limit is out of range: {error}"
            ))
        })?;
        self.query_bookmarks(
            "SELECT id, url, title, created_at FROM bookmarks \
             WHERE instr(lower(url), lower(?1)) > 0 \
                OR instr(lower(coalesce(title, '')), lower(?1)) > 0 \
             ORDER BY created_at DESC, rowid DESC LIMIT ?2",
            params![query, limit],
        )
    }

    /// Updates the bookmark with id `id`: writes `url` + the optional
    /// `title` (the D142 [`Storage::update_download`] mirror — the
    /// full-state write of the two editable fields; the creation time
    /// rides untouched — editing a bookmark does not reorder it).
    ///
    /// Idempotent posture: updating a bookmark that was never added (or
    /// was already removed) succeeds as a no-op (the D142 sibling shape
    /// — the stale id is a race the v0 does not model; a "not found"
    /// report is a recorded refinement). Url validation belongs to the
    /// producer layer (the D77/D139 posture — the store trusts its
    /// caller; the app's edit intercept gates the empty url).
    pub fn update_bookmark(
        &self,
        id: &str,
        url: &str,
        title: Option<&str>,
    ) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE bookmarks SET url = ?2, title = ?3 WHERE id = ?1",
                params![id, url, title],
            )
            .map_err(|error| query_error("updating the bookmark", error))?;
        Ok(())
    }

    /// Removes the bookmark with id `id`. Idempotent: removing a bookmark
    /// that was never added (or was already removed) succeeds (the browser
    /// shape — the KV-remove/clear posture extends).
    pub fn remove_bookmark(&self, id: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM bookmarks WHERE id = ?1", params![id])
            .map_err(|error| query_error("removing the bookmark", error))?;
        Ok(())
    }

    /// Removes every recorded bookmark. The key-value store, the visit
    /// history, and the download store are untouched (the concerns stay
    /// isolated — D77 vs D136 vs D139 vs D142; the D138 history-clear +
    /// the D146 download-clear sibling shape).
    pub fn clear_bookmarks(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM bookmarks", params![])
            .map_err(|error| query_error("clearing the bookmarks", error))?;
        Ok(())
    }

    /// Runs a bookmark-shaped query (the `id, url, title, created_at`
    /// projection) and maps the rows onto [`Bookmark`]s — the
    /// negative-timestamp read fails closed (the D56 tamper class: the
    /// stored value is always below 2^48 under the generate gate).
    fn query_bookmarks(
        &self,
        sql: &str,
        arguments: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Bookmark>, StorageError> {
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|error| query_error("preparing the bookmark listing", error))?;
        let rows = statement
            .query_map(arguments, |row: &Row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(|error| query_error("listing the bookmarks", error))?;
        let raw = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| query_error("reading the bookmarks", error))?;
        raw.into_iter()
            .map(|(id, url, title, created_at)| {
                Ok(Bookmark {
                    id,
                    url,
                    title,
                    created_at_ms: u64::try_from(created_at).map_err(|error| {
                        StorageError::Query(format!(
                            "reading the bookmarks: the bookmark time is out of range: {error}"
                        ))
                    })?,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::Storage;

    fn memory() -> Storage {
        Storage::open_in_memory().expect("the in-memory store opens")
    }

    fn add(storage: &Storage, url: &str, title: Option<&str>, at: u64) -> String {
        storage
            .add_bookmark(url, title, at)
            .expect("the bookmark adds")
    }

    #[test]
    fn should_add_a_bookmark_and_return_its_id_when_add_bookmark() {
        let storage = memory();
        let id = add(&storage, "https://example.test/a", Some("A page"), 1000);
        assert_eq!(id.len(), 26, "the id is a 26-char ULID");
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(bookmarks.len(), 1, "the added bookmark reads back");
        assert_eq!(bookmarks[0].id, id, "the returned id is the bookmark's id");
        assert_eq!(bookmarks[0].url, "https://example.test/a");
        assert_eq!(bookmarks[0].title.as_deref(), Some("A page"));
        assert_eq!(bookmarks[0].created_at_ms, 1000);
    }

    #[test]
    fn should_add_a_titleless_bookmark_when_title_is_none() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(
            bookmarks[0].title, None,
            "the titleless bookmark carries no title"
        );
    }

    #[test]
    fn should_list_bookmarks_newest_first_when_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        add(&storage, "https://example.test/c", None, 1500);
        add(&storage, "https://example.test/b", None, 2000);
        let urls: Vec<String> = storage
            .bookmarks(10)
            .expect("the listing lands")
            .into_iter()
            .map(|bookmark| bookmark.url)
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://example.test/b".to_owned(),
                "https://example.test/c".to_owned(),
                "https://example.test/a".to_owned(),
            ],
            "the listing runs newest-first by creation time"
        );
    }

    #[test]
    fn should_cut_the_listing_at_the_limit_when_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        add(&storage, "https://example.test/b", None, 2000);
        add(&storage, "https://example.test/c", None, 3000);
        let bookmarks = storage.bookmarks(2).expect("the listing lands");
        assert_eq!(bookmarks.len(), 2, "the limit cuts the listing");
        assert_eq!(
            bookmarks[0].url, "https://example.test/c",
            "the newest survives the cut"
        );
        assert_eq!(bookmarks[1].url, "https://example.test/b");
    }

    #[test]
    fn should_list_nothing_when_limit_is_zero() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        assert!(
            storage.bookmarks(0).expect("the listing lands").is_empty(),
            "a zero limit lists nothing"
        );
    }

    #[test]
    fn should_break_same_millisecond_ties_by_insertion_when_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/first", None, 1000);
        add(&storage, "https://example.test/second", None, 1000);
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(
            bookmarks[0].url, "https://example.test/second",
            "the later-added same-millisecond bookmark reads as newer"
        );
        assert_eq!(bookmarks[1].url, "https://example.test/first");
    }

    #[test]
    fn should_search_by_url_substring_when_search_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/rust", None, 1000);
        add(&storage, "https://other.test/page", None, 2000);
        let hits = storage
            .search_bookmarks("example", 10)
            .expect("the search lands");
        assert_eq!(hits.len(), 1, "the url substring matches");
        assert_eq!(hits[0].url, "https://example.test/rust");
    }

    #[test]
    fn should_search_case_insensitively_when_search_bookmarks() {
        let storage = memory();
        add(
            &storage,
            "https://Example.test/Rust",
            Some("Rust Guide"),
            1000,
        );
        assert_eq!(
            storage
                .search_bookmarks("rust", 10)
                .expect("the search lands")
                .len(),
            1,
            "the url matches case-insensitively (ASCII)"
        );
        assert_eq!(
            storage
                .search_bookmarks("RUST", 10)
                .expect("the search lands")
                .len(),
            1,
            "the query matches case-insensitively (ASCII)"
        );
        assert_eq!(
            storage
                .search_bookmarks("guide", 10)
                .expect("the search lands")
                .len(),
            1,
            "the title matches case-insensitively (ASCII)"
        );
    }

    #[test]
    fn should_not_match_a_null_title_when_search_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        assert!(
            storage
                .search_bookmarks("missing", 10)
                .expect("the search lands")
                .is_empty(),
            "the null title matches nothing"
        );
    }

    #[test]
    fn should_return_nothing_when_the_query_matches_no_bookmark() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        assert!(
            storage
                .search_bookmarks("zzz", 10)
                .expect("the search lands")
                .is_empty(),
            "a non-matching query reads empty"
        );
    }

    #[test]
    fn should_update_the_bookmark_fields_when_update_bookmark() {
        // The edit surface (D148 — the D142 `update_download` mirror):
        // the update writes the url + the title (both transitions ride:
        // Some→Some, Some→None, None→Some); the creation time rides
        // untouched (editing does not reorder).
        let storage = memory();
        let id = add(&storage, "https://example.test/a", Some("A page"), 1000);
        storage
            .update_bookmark(&id, "https://example.test/b", Some("B page"))
            .expect("the update lands");
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(bookmarks.len(), 1, "the update adds no row");
        assert_eq!(bookmarks[0].url, "https://example.test/b");
        assert_eq!(bookmarks[0].title.as_deref(), Some("B page"));
        assert_eq!(bookmarks[0].created_at_ms, 1000, "the time rides untouched");
        // The title clears (Some→None) and comes back (None→Some).
        storage
            .update_bookmark(&id, "https://example.test/b", None)
            .expect("the titleless update lands");
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(bookmarks[0].title, None, "the title cleared");
        storage
            .update_bookmark(&id, "https://example.test/c", Some("C page"))
            .expect("the retitled update lands");
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(bookmarks[0].url, "https://example.test/c");
        assert_eq!(bookmarks[0].title.as_deref(), Some("C page"));
    }

    #[test]
    fn should_no_op_when_the_bookmark_is_absent_on_update() {
        // The D142 `update_download` mirror: updating a bookmark that was
        // never added (or was already removed) succeeds as a no-op (the
        // stale id is a race the v0 does not model).
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        storage
            .update_bookmark("01JR0000000000000000000000", "https://example.test/z", None)
            .expect("the absent update succeeds as a no-op");
        let bookmarks = storage.bookmarks(10).expect("the listing lands");
        assert_eq!(bookmarks.len(), 1, "the listing keeps its row");
        assert_eq!(
            bookmarks[0].url, "https://example.test/a",
            "the absent id wrote nothing"
        );
    }

    #[test]
    fn should_remove_a_bookmark_when_remove_bookmark() {
        let storage = memory();
        let keep = add(&storage, "https://example.test/keep", None, 1000);
        let drop = add(&storage, "https://example.test/drop", None, 2000);
        storage.remove_bookmark(&drop).expect("the removal lands");
        let urls: Vec<String> = storage
            .bookmarks(10)
            .expect("the listing lands")
            .into_iter()
            .map(|bookmark| bookmark.url)
            .collect();
        assert_eq!(
            urls,
            vec!["https://example.test/keep".to_owned()],
            "only the removed bookmark is gone"
        );
        assert!(!urls.contains(&keep));
    }

    #[test]
    fn should_remove_idempotently_when_the_bookmark_is_absent() {
        let storage = memory();
        // The KV-remove/clear posture: removing an absent bookmark succeeds
        // (the browser shape — no error for an already-gone bookmark).
        storage
            .remove_bookmark("01JR0000000000000000000000")
            .expect("the absent removal succeeds");
        assert!(
            storage.bookmarks(10).expect("the listing lands").is_empty(),
            "the listing stays empty"
        );
    }

    #[test]
    fn should_clear_every_bookmark_when_clear_bookmarks() {
        let storage = memory();
        add(&storage, "https://example.test/a", None, 1000);
        add(&storage, "https://other.test/b", None, 2000);
        storage.clear_bookmarks().expect("the clear lands");
        assert!(
            storage.bookmarks(10).expect("the listing lands").is_empty(),
            "every bookmark is gone"
        );
    }

    #[test]
    fn should_keep_the_other_tables_unaffected_when_clear_bookmarks() {
        // The concerns stay isolated (the D138 history-clear / D146
        // download-clear sibling shape): the KV store + the visit history
        // + the download store ride untouched by the bookmark clear.
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the KV write lands");
        storage
            .record_visit("https://example.test/v", "example.test", None, 500)
            .expect("the visit records");
        storage
            .add_download("https://example.test/d", "d.bin", 700)
            .expect("the download adds");
        add(&storage, "https://example.test/b", None, 1000);
        storage.clear_bookmarks().expect("the clear lands");
        assert!(
            storage.bookmarks(10).expect("the listing lands").is_empty(),
            "every bookmark is gone"
        );
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the bookmark clear"
        );
        assert_eq!(
            storage.visits(10).expect("the listing lands").len(),
            1,
            "the visit history survives the bookmark clear"
        );
        assert_eq!(
            storage.downloads(10).expect("the listing lands").len(),
            1,
            "the download store survives the bookmark clear"
        );
    }

    #[test]
    fn should_keep_the_other_tables_unaffected_when_bookmark_operations() {
        // The concerns stay isolated (D77 vs D136 vs D139): the KV store +
        // the visit history ride untouched by the bookmark surfaces.
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the KV write lands");
        storage
            .record_visit("https://example.test/v", "example.test", None, 500)
            .expect("the visit records");
        add(&storage, "https://example.test/a", None, 1000);
        let bookmark_id = storage.bookmarks(10).expect("the listing lands")[0]
            .id
            .clone();
        storage
            .remove_bookmark(&bookmark_id)
            .expect("the removal lands");
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the bookmark operations"
        );
        assert_eq!(
            storage.visits(10).expect("the listing lands").len(),
            1,
            "the visit history survives the bookmark operations"
        );
    }

    #[test]
    fn should_fail_closed_when_the_bookmark_timestamp_overflows_the_ulid_range() {
        let storage = memory();
        let error = storage
            .add_bookmark("https://example.test/a", None, 1u64 << 48)
            .expect_err("the overflow fails closed");
        assert!(
            matches!(error, crate::StorageError::Id(_)),
            "the range gate reports as an id-generation failure: {error}"
        );
        assert!(
            storage.bookmarks(10).expect("the listing lands").is_empty(),
            "the failed add stores nothing"
        );
    }
}
