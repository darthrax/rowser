//! The visit history store (D136 — the Phase 4 opening move; features.md
//! C4): one row per recorded visit — ULID id (D10), url, the opaque site
//! key, the optional title, and the visit time — over the v2 schema's
//! `visits` table. The listing/search/clear surface is the data layer the
//! history UI, the omnibox suggestions, and the clear-site settings ride.
//!
//! The store stays thin (the D77 posture): urls and site keys are opaque
//! strings — normalization and validation belong to the producer layer
//! (the app wiring computes the site from the URL); the wall time is
//! host-driven (the D68 posture — the caller passes `visited_at_ms`).
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (visits survive
//! close/reopen of a file) rides the crate's integration test in
//! `tests/persistence.rs`.

use rusqlite::{Row, params};

use crate::store::query_error;
use crate::{Storage, StorageError, ulid};

/// One recorded visit: the data shape the history surfaces read (D136).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    /// The visit's ULID id (D10 — the time-sortable 26-char identifier
    /// [`Storage::record_visit`] generated for it).
    pub id: String,
    /// The visited URL, as recorded (opaque — the store does not parse
    /// or normalize it; the producer layer owns that).
    pub url: String,
    /// The opaque site key the visit belongs to (the producer layer
    /// computes it from the URL — the D77 opaque-origins posture extends;
    /// [`Storage::clear_site`] matches it exactly).
    pub site: String,
    /// The page title at visit time, when known (`None` when the visit
    /// carried none).
    pub title: Option<String>,
    /// The visit time in milliseconds since the Unix epoch (UTC — the
    /// host-driven wall-time shape, the D68 posture).
    pub visited_at_ms: u64,
}

impl Storage {
    /// Records a visit of `url` (the opaque site key `site`, the optional
    /// `title`, at `visited_at_ms` since the Unix epoch) and returns the
    /// new visit's ULID id (D10).
    ///
    /// Fail-closed (the D36 posture): a `visited_at_ms` at or beyond the
    /// 48-bit ULID range is a [`StorageError::Id`] and stores nothing.
    /// Url/site validation and the site computation belong to the producer
    /// layer (the D77 posture — the store trusts its caller).
    pub fn record_visit(
        &self,
        url: &str,
        site: &str,
        title: Option<&str>,
        visited_at_ms: u64,
    ) -> Result<String, StorageError> {
        let id = ulid::generate(visited_at_ms)?;
        // The generate gate caps the timestamp below 2^48, so the SQLite
        // INTEGER binding cannot overflow; the conversion still fails
        // closed rather than assume.
        let visited_at = i64::try_from(visited_at_ms).map_err(|error| {
            StorageError::Query(format!(
                "recording the visit: the timestamp is unbindable: {error}"
            ))
        })?;
        self.conn
            .execute(
                "INSERT INTO visits (id, url, site, title, visited_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, url, site, title, visited_at],
            )
            .map_err(|error| query_error("recording the visit", error))?;
        Ok(id)
    }

    /// Lists at most `limit` visits, newest-first by visit time (a
    /// same-millisecond tie reads by insertion order — the later-recorded
    /// visit is newer). A `limit` of zero lists nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .record_visit("https://example.test/a", "example.test", Some("A"), 1000)
    ///     .expect("the first visit records");
    /// storage
    ///     .record_visit("https://example.test/b", "example.test", None, 2000)
    ///     .expect("the second visit records");
    /// let visits = storage.visits(10).expect("the listing lands");
    /// assert_eq!(visits.len(), 2);
    /// assert_eq!(visits[0].url, "https://example.test/b", "newest-first");
    /// ```
    pub fn visits(&self, limit: usize) -> Result<Vec<Visit>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "listing the visits: the limit is out of range: {error}"
            ))
        })?;
        self.query_visits(
            "SELECT id, url, site, title, visited_at FROM visits \
             ORDER BY visited_at DESC, rowid DESC LIMIT ?1",
            params![limit],
        )
    }

    /// Lists at most `limit` visits whose url or title contains `query`
    /// as a literal substring (ASCII case-insensitive — SQLite's `lower`
    /// covers ASCII only; a non-ASCII case-insensitive match is a recorded
    /// refinement), newest-first like [`Storage::visits`]. An empty query
    /// matches every visit (the browser shape).
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Visit>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "searching the visits: the limit is out of range: {error}"
            ))
        })?;
        self.query_visits(
            "SELECT id, url, site, title, visited_at FROM visits \
             WHERE instr(lower(url), lower(?1)) > 0 \
                OR instr(lower(coalesce(title, '')), lower(?1)) > 0 \
             ORDER BY visited_at DESC, rowid DESC LIMIT ?2",
            params![query, limit],
        )
    }

    /// Removes every recorded visit. The key-value store is untouched (the
    /// concerns stay isolated — D77 vs D136).
    pub fn clear_all(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM visits", params![])
            .map_err(|error| query_error("clearing the visit history", error))?;
        Ok(())
    }

    /// Removes every visit recorded under the opaque site key `site`
    /// (exact match — the producer layer computes the site from the URL;
    /// the store does not parse it). Other sites are untouched.
    pub fn clear_site(&self, site: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM visits WHERE site = ?1", params![site])
            .map_err(|error| query_error("clearing the site's visits", error))?;
        Ok(())
    }

    /// Runs a visit-shaped query (the `id, url, site, title, visited_at`
    /// projection) and maps the rows onto [`Visit`]s — the negative-timestamp
    /// read fails closed (the D56 tamper class: the stored value is always
    /// below 2^48 under the generate gate).
    fn query_visits(
        &self,
        sql: &str,
        arguments: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Visit>, StorageError> {
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|error| query_error("preparing the visit listing", error))?;
        let rows = statement
            .query_map(arguments, |row: &Row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|error| query_error("listing the visits", error))?;
        let raw = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| query_error("reading the visits", error))?;
        raw.into_iter()
            .map(|(id, url, site, title, visited_at)| {
                Ok(Visit {
                    id,
                    url,
                    site,
                    title,
                    visited_at_ms: u64::try_from(visited_at).map_err(|error| {
                        StorageError::Query(format!(
                            "reading the visits: the visit time is out of range: {error}"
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

    fn record(storage: &Storage, url: &str, site: &str, title: Option<&str>, at: u64) -> String {
        storage
            .record_visit(url, site, title, at)
            .expect("the visit records")
    }

    #[test]
    fn should_record_a_visit_and_return_its_id_when_record_visit() {
        let storage = memory();
        let id = record(
            &storage,
            "https://example.test/a",
            "example.test",
            Some("A page"),
            1000,
        );
        assert_eq!(id.len(), 26, "the id is a 26-char ULID");
        let visits = storage.visits(10).expect("the listing lands");
        assert_eq!(visits.len(), 1, "the recorded visit reads back");
        assert_eq!(visits[0].id, id, "the returned id is the visit's id");
        assert_eq!(visits[0].url, "https://example.test/a");
        assert_eq!(visits[0].site, "example.test");
        assert_eq!(visits[0].title.as_deref(), Some("A page"));
        assert_eq!(visits[0].visited_at_ms, 1000);
    }

    #[test]
    fn should_record_a_titleless_visit_when_title_is_none() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        let visits = storage.visits(10).expect("the listing lands");
        assert_eq!(
            visits[0].title, None,
            "the titleless visit carries no title"
        );
    }

    #[test]
    fn should_list_visits_newest_first_when_visits() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        record(
            &storage,
            "https://example.test/c",
            "example.test",
            None,
            1500,
        );
        record(
            &storage,
            "https://example.test/b",
            "example.test",
            None,
            2000,
        );
        let urls: Vec<String> = storage
            .visits(10)
            .expect("the listing lands")
            .into_iter()
            .map(|visit| visit.url)
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://example.test/b".to_owned(),
                "https://example.test/c".to_owned(),
                "https://example.test/a".to_owned(),
            ],
            "the listing runs newest-first by visit time"
        );
    }

    #[test]
    fn should_cut_the_listing_at_the_limit_when_visits() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        record(
            &storage,
            "https://example.test/b",
            "example.test",
            None,
            2000,
        );
        record(
            &storage,
            "https://example.test/c",
            "example.test",
            None,
            3000,
        );
        let visits = storage.visits(2).expect("the listing lands");
        assert_eq!(visits.len(), 2, "the limit cuts the listing");
        assert_eq!(
            visits[0].url, "https://example.test/c",
            "the newest survives the cut"
        );
        assert_eq!(visits[1].url, "https://example.test/b");
    }

    #[test]
    fn should_list_nothing_when_limit_is_zero() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        assert!(
            storage.visits(0).expect("the listing lands").is_empty(),
            "a zero limit lists nothing"
        );
    }

    #[test]
    fn should_break_same_millisecond_ties_by_insertion_when_visits() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/first",
            "example.test",
            None,
            1000,
        );
        record(
            &storage,
            "https://example.test/second",
            "example.test",
            None,
            1000,
        );
        let visits = storage.visits(10).expect("the listing lands");
        assert_eq!(
            visits[0].url, "https://example.test/second",
            "the later-recorded same-millisecond visit reads as newer"
        );
        assert_eq!(visits[1].url, "https://example.test/first");
    }

    #[test]
    fn should_search_by_url_substring_when_search() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/rust",
            "example.test",
            None,
            1000,
        );
        record(
            &storage,
            "https://other.test/page",
            "other.test",
            None,
            2000,
        );
        let hits = storage.search("example", 10).expect("the search lands");
        assert_eq!(hits.len(), 1, "the url substring matches");
        assert_eq!(hits[0].url, "https://example.test/rust");
    }

    #[test]
    fn should_search_case_insensitively_when_search() {
        let storage = memory();
        record(
            &storage,
            "https://Example.test/Rust",
            "example.test",
            Some("Rust Guide"),
            1000,
        );
        assert_eq!(
            storage.search("rust", 10).expect("the search lands").len(),
            1,
            "the url matches case-insensitively (ASCII)"
        );
        assert_eq!(
            storage.search("RUST", 10).expect("the search lands").len(),
            1,
            "the query matches case-insensitively (ASCII)"
        );
        assert_eq!(
            storage.search("guide", 10).expect("the search lands").len(),
            1,
            "the title matches case-insensitively (ASCII)"
        );
    }

    #[test]
    fn should_not_match_a_null_title_when_search() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        assert!(
            storage
                .search("missing", 10)
                .expect("the search lands")
                .is_empty(),
            "the null title matches nothing"
        );
    }

    #[test]
    fn should_return_nothing_when_the_query_matches_no_visit() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        assert!(
            storage
                .search("zzz", 10)
                .expect("the search lands")
                .is_empty(),
            "a non-matching query reads empty"
        );
    }

    #[test]
    fn should_clear_every_visit_when_clear_all() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        record(&storage, "https://other.test/b", "other.test", None, 2000);
        storage.clear_all().expect("the clear lands");
        assert!(
            storage.visits(10).expect("the listing lands").is_empty(),
            "every visit is gone"
        );
    }

    #[test]
    fn should_keep_the_kv_store_unaffected_when_clear_all() {
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the write lands");
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        storage.clear_all().expect("the clear lands");
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the history clear"
        );
    }

    #[test]
    fn should_clear_only_the_named_site_when_clear_site() {
        let storage = memory();
        record(
            &storage,
            "https://example.test/a",
            "example.test",
            None,
            1000,
        );
        record(
            &storage,
            "https://example.test/b",
            "example.test",
            None,
            1500,
        );
        record(&storage, "https://other.test/c", "other.test", None, 2000);
        storage.clear_site("example.test").expect("the clear lands");
        let urls: Vec<String> = storage
            .visits(10)
            .expect("the listing lands")
            .into_iter()
            .map(|visit| visit.url)
            .collect();
        assert_eq!(
            urls,
            vec!["https://other.test/c".to_owned()],
            "only the named site's visits are cleared"
        );
    }

    #[test]
    fn should_fail_closed_when_the_visit_timestamp_overflows_the_ulid_range() {
        let storage = memory();
        let error = storage
            .record_visit("https://example.test/a", "example.test", None, 1u64 << 48)
            .expect_err("the overflow fails closed");
        assert!(
            matches!(error, crate::StorageError::Id(_)),
            "the range gate reports as an id-generation failure: {error}"
        );
        assert!(
            storage.visits(10).expect("the listing lands").is_empty(),
            "the failed record stores nothing"
        );
    }
}
