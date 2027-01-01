//! The origin-scoped key-value store (D77) + the schema owner: the
//! `localStorage`/`sessionStorage` data shape — entries keyed by
//! (origin, key) with opaque string values — and the versioned schema the
//! visit history (D136, `history.rs`) rides.
//!
//! v0 scope: the store itself. The realm-side `localStorage`/
//! `sessionStorage` globals and the app's profile-directory wiring are
//! recorded follow-ups (the D77 refinement list). Origin strings are
//! opaque keys here: normalization and validation belong to the layer
//! that produces origins (the navigation/realm wiring), not to the store.
//!
//! The schema ladder (the D77 recorded shape — "the ladder lands with the
//! first migration"): each rung is a `version < N` step; step 1 is the v0
//! entries table, step 2 (D136) adds the history's `visits` table, step 3
//! (D139) adds the bookmark store's `bookmarks` table, step 4 (D142) adds
//! the download store's `downloads` table, and step 5 (D160) adds the
//! settings store's `settings` table. A database stamped newer than
//! [`SCHEMA_VERSION`] fails closed.
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (entries survive
//! close/reopen of a file) is the crate's integration test in
//! `tests/persistence.rs`.

use std::path::Path;

use rusqlite::{Connection, params};

use crate::StorageError;

/// The schema version this build writes and understands. Bumped by a
/// migration leg; a database stamped higher fails closed
/// ([`StorageError::SchemaVersion`]).
pub(crate) const SCHEMA_VERSION: u64 = 5;

/// The v0 table: origin-scoped entries. The `(origin, key)` primary key
/// doubles as the upsert's conflict target; the rowid keeps insertion
/// order observable through [`Storage::keys`].
const CREATE_ENTRIES_TABLE: &str = "CREATE TABLE IF NOT EXISTS storage_entries (
    origin TEXT NOT NULL,
    key    TEXT NOT NULL,
    value  TEXT NOT NULL,
    PRIMARY KEY (origin, key)
)";

/// The v2 table (D136 — the first migration rung): one row per recorded
/// visit. The `id` is the visit's ULID (D10 — the primary key); `site` is
/// the opaque site key the producer layer computes (the D77
/// opaque-origins posture extends); `visited_at` is milliseconds since the
/// Unix epoch (the host-driven wall-time shape, D68). The rowid keeps the
/// insertion order observable (the same-millisecond tiebreak in the
/// history listings).
const CREATE_VISITS_TABLE: &str = "CREATE TABLE IF NOT EXISTS visits (
    id         TEXT PRIMARY KEY,
    url        TEXT NOT NULL,
    site       TEXT NOT NULL,
    title      TEXT,
    visited_at INTEGER NOT NULL
)";

/// The v3 table (D139 — the second migration rung): one row per saved
/// bookmark. The `id` is the bookmark's ULID (D10 — the primary key);
/// `created_at` is milliseconds since the Unix epoch (the host-driven
/// wall-time shape, D68). The rowid keeps the insertion order observable
/// (the same-millisecond tiebreak in the bookmark listings). Bookmarks
/// carry no site key (the per-site clear is a history/settings concern —
/// D136); a bookmark is an explicit user save.
const CREATE_BOOKMARKS_TABLE: &str = "CREATE TABLE IF NOT EXISTS bookmarks (
    id         TEXT PRIMARY KEY,
    url        TEXT NOT NULL,
    title      TEXT,
    created_at INTEGER NOT NULL
)";

/// The v4 table (D142 — the third migration rung): one row per recorded
/// download. The `id` is the download's ULID (D10 — the primary key);
/// `url`/`filename` are opaque strings (the safe-filename handling (M14)
/// belongs to the producer layer); `state` is the lifecycle state's TEXT
/// shape (the D142 `DownloadState` mapping); `bytes_received`/`total_bytes`
/// are the byte progress; `created_at`/`completed_at` are milliseconds
/// since the Unix epoch (the host-driven wall-time shape, D68). The rowid
/// keeps the insertion order observable (the same-millisecond tiebreak in
/// the download listings).
const CREATE_DOWNLOADS_TABLE: &str = "CREATE TABLE IF NOT EXISTS downloads (
    id             TEXT PRIMARY KEY,
    url            TEXT NOT NULL,
    filename       TEXT NOT NULL,
    state          TEXT NOT NULL,
    bytes_received INTEGER NOT NULL,
    total_bytes    INTEGER,
    created_at     INTEGER NOT NULL,
    completed_at   INTEGER
)";

/// The v5 table (D160 — the fourth migration rung): one row per recorded
/// setting. The `key` is the setting's identity (the producer layer's
/// vocabulary — the D77 KV posture extends: no ULID, the key is the id);
/// `value` is the opaque string value (the D77/D139 posture —
/// normalization and validation belong to the producer layer; the D148
/// shape — the app's set intercept owns the empty-value normalization).
const CREATE_SETTINGS_TABLE: &str = "CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
)";

/// A SQLite-backed store of origin-scoped key-value entries — the data
/// shape behind `localStorage`/`sessionStorage` (D77).
///
/// One [`Storage`] owns one database connection; the engine is
/// single-threaded by construction (the D55 posture), so the store is not
/// `Send`/`Sync`. The rusqlite types stay private: callers see only the
/// typed [`StorageError`] (the D55 seam discipline).
#[derive(Debug)]
pub struct Storage {
    /// The database connection (crate-visible: the history surface in
    /// `history.rs` rides the same connection — the D55 single-owner
    /// posture).
    pub(crate) conn: Connection,
}

impl Storage {
    /// Opens (creating the file if needed) the database at `path` and
    /// migrates it to the schema version this build understands.
    ///
    /// Fail-closed: an unwritable path or a newer schema is a
    /// [`StorageError`], never a panic. The parent directory must exist —
    /// profile-directory creation belongs to the app wiring (a recorded
    /// D77 refinement).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = Connection::open(path).map_err(|error| StorageError::Open(error.to_string()))?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    /// Opens a fresh in-memory store (no file, no persistence) — the test
    /// and ephemeral-session shape.
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .set("https://example.test", "token", "abc")
    ///     .expect("the write lands");
    /// assert_eq!(
    ///     storage
    ///         .get("https://example.test", "token")
    ///         .expect("the read lands"),
    ///     Some("abc".to_owned()),
    /// );
    /// ```
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn =
            Connection::open_in_memory().map_err(|error| StorageError::Open(error.to_string()))?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    /// Returns the value stored under `key` for `origin`, or `None` when
    /// the key was never set (or was removed).
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// assert_eq!(
    ///     storage
    ///         .get("https://example.test", "token")
    ///         .expect("the read lands"),
    ///     None,
    /// );
    /// ```
    pub fn get(&self, origin: &str, key: &str) -> Result<Option<String>, StorageError> {
        match self.conn.query_row(
            "SELECT value FROM storage_entries WHERE origin = ?1 AND key = ?2",
            params![origin, key],
            |row| row.get::<_, String>(0),
        ) {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(query_error("reading the entry", error)),
        }
    }

    /// Stores `value` under `key` for `origin`, replacing any previous
    /// value. The overwrite keeps the key's insertion position in
    /// [`keys`](Storage::keys).
    pub fn set(&self, origin: &str, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "INSERT INTO storage_entries (origin, key, value) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (origin, key) DO UPDATE SET value = excluded.value",
                params![origin, key, value],
            )
            .map_err(|error| query_error("writing the entry", error))?;
        Ok(())
    }

    /// Removes `key` from `origin`. Idempotent: removing a key that was
    /// never set succeeds (the browser shape).
    pub fn remove(&self, origin: &str, key: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "DELETE FROM storage_entries WHERE origin = ?1 AND key = ?2",
                params![origin, key],
            )
            .map_err(|error| query_error("removing the entry", error))?;
        Ok(())
    }

    /// Removes every entry for `origin`; other origins are untouched.
    pub fn clear(&self, origin: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "DELETE FROM storage_entries WHERE origin = ?1",
                params![origin],
            )
            .map_err(|error| query_error("clearing the origin", error))?;
        Ok(())
    }

    /// Lists the keys stored under `origin` in insertion order. An
    /// overwrite keeps a key's position; a remove + re-set re-inserts at
    /// the end.
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .set("https://example.test", "a", "1")
    ///     .expect("the write lands");
    /// storage
    ///     .set("https://example.test", "b", "2")
    ///     .expect("the write lands");
    /// assert_eq!(
    ///     storage
    ///         .keys("https://example.test")
    ///         .expect("the key listing lands"),
    ///     vec!["a".to_owned(), "b".to_owned()],
    /// );
    /// ```
    pub fn keys(&self, origin: &str) -> Result<Vec<String>, StorageError> {
        let mut statement = self
            .conn
            .prepare("SELECT key FROM storage_entries WHERE origin = ?1 ORDER BY rowid")
            .map_err(|error| query_error("preparing the key listing", error))?;
        let rows = statement
            .query_map(params![origin], |row| row.get::<_, String>(0))
            .map_err(|error| query_error("listing the keys", error))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| query_error("reading the keys", error))
    }

    /// Lists every `(key, value)` pair stored under `origin` in insertion
    /// order — the bulk read the consumer chain's hydration preload rides
    /// (D79; the `keys` + per-key `get` pair would be an N+1).
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .set("https://example.test", "token", "abc")
    ///     .expect("the write lands");
    /// assert_eq!(
    ///     storage
    ///         .entries("https://example.test")
    ///         .expect("the listing lands"),
    ///     vec![("token".to_owned(), "abc".to_owned())],
    /// );
    /// ```
    pub fn entries(&self, origin: &str) -> Result<Vec<(String, String)>, StorageError> {
        let mut statement = self
            .conn
            .prepare("SELECT key, value FROM storage_entries WHERE origin = ?1 ORDER BY rowid")
            .map_err(|error| query_error("preparing the entry listing", error))?;
        let rows = statement
            .query_map(params![origin], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| query_error("listing the entries", error))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| query_error("reading the entries", error))
    }

    /// The number of entries stored under `origin`.
    pub fn len(&self, origin: &str) -> Result<usize, StorageError> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM storage_entries WHERE origin = ?1",
                params![origin],
                |row| row.get(0),
            )
            .map_err(|error| query_error("counting the entries", error))?;
        // COUNT(*) is non-negative; the conversion only fails on the absurd.
        usize::try_from(count)
            .map_err(|error| StorageError::Query(format!("counting the entries: {error}")))
    }

    /// Whether `origin` stores no entries.
    pub fn is_empty(&self, origin: &str) -> Result<bool, StorageError> {
        Ok(self.len(origin)? == 0)
    }
}

/// Maps a database-layer failure onto [`StorageError::Query`] with the
/// operation as context (the meaningful-message posture).
pub(crate) fn query_error(operation: &str, error: rusqlite::Error) -> StorageError {
    StorageError::Query(format!("{operation}: {error}"))
}

/// Brings `conn` to [`SCHEMA_VERSION`] along the migration ladder: each
/// rung is a `version < N` step (step 1 — the v0 entries table; step 2 —
/// the D136 visits table; step 3 — the D139 bookmarks table; step 4 — the
/// D142 downloads table; step 5 — the D160 settings table), fresh
/// connections run every rung, current ones pass through, and a newer
/// schema fails closed rather than risk writing under an unknown shape.
fn migrate(conn: &Connection) -> Result<(), StorageError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|error| StorageError::Open(format!("reading the schema version: {error}")))?;
    if version > SCHEMA_VERSION as i64 {
        // The branch only runs above the known maximum, so the version is
        // a small positive integer; saturate rather than panic on the absurd.
        return Err(StorageError::SchemaVersion(
            u64::try_from(version).unwrap_or(u64::MAX),
        ));
    }
    if version < 1 {
        conn.execute_batch(CREATE_ENTRIES_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
    }
    if version < 2 {
        conn.execute_batch(CREATE_VISITS_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
    }
    if version < 3 {
        conn.execute_batch(CREATE_BOOKMARKS_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
    }
    if version < 4 {
        conn.execute_batch(CREATE_DOWNLOADS_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
    }
    if version < 5 {
        conn.execute_batch(CREATE_SETTINGS_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
    }
    if version < SCHEMA_VERSION as i64 {
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
            .map_err(|error| StorageError::Open(format!("stamping the schema version: {error}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{Storage, StorageError};

    fn memory() -> Storage {
        Storage::open_in_memory().expect("the in-memory store opens")
    }

    #[test]
    fn should_roundtrip_a_value_when_set_then_get() {
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the write lands");
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the value roundtrips through the store"
        );
    }

    #[test]
    fn should_return_none_when_key_was_never_set() {
        let storage = memory();
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            None,
            "an unset key reads as None"
        );
    }

    #[test]
    fn should_overwrite_the_value_when_set_again() {
        let storage = memory();
        storage
            .set("https://example.test", "token", "one")
            .expect("the first write lands");
        storage
            .set("https://example.test", "token", "two")
            .expect("the overwrite lands");
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("two".to_owned()),
            "the latest write wins"
        );
    }

    #[test]
    fn should_remove_only_the_named_key_when_remove() {
        let storage = memory();
        storage
            .set("https://example.test", "a", "1")
            .expect("the write lands");
        storage
            .set("https://example.test", "b", "2")
            .expect("the write lands");
        storage
            .remove("https://example.test", "a")
            .expect("the remove lands");
        assert_eq!(
            storage
                .get("https://example.test", "a")
                .expect("the read lands"),
            None,
            "the removed key is gone"
        );
        assert_eq!(
            storage
                .get("https://example.test", "b")
                .expect("the read lands"),
            Some("2".to_owned()),
            "the sibling key survives"
        );
    }

    #[test]
    fn should_succeed_when_removing_a_missing_key() {
        let storage = memory();
        storage
            .remove("https://example.test", "missing")
            .expect("removing a missing key succeeds (the browser shape)");
    }

    #[test]
    fn should_clear_only_the_named_origin_when_clear() {
        let storage = memory();
        storage
            .set("https://example.test", "a", "1")
            .expect("the write lands");
        storage
            .set("https://other.test", "a", "x")
            .expect("the write lands");
        storage
            .clear("https://example.test")
            .expect("the clear lands");
        assert!(
            storage
                .is_empty("https://example.test")
                .expect("the empty check lands"),
            "the cleared origin is empty"
        );
        assert_eq!(
            storage
                .get("https://other.test", "a")
                .expect("the read lands"),
            Some("x".to_owned()),
            "the other origin survives the clear"
        );
    }

    #[test]
    fn should_keep_origins_isolated_when_reading() {
        let storage = memory();
        storage
            .set("https://example.test", "token", "one")
            .expect("the write lands");
        assert_eq!(
            storage
                .get("https://other.test", "token")
                .expect("the read lands"),
            None,
            "the other origin does not see the entry"
        );
    }

    #[test]
    fn should_list_keys_in_insertion_order_when_keys() {
        let storage = memory();
        storage
            .set("https://example.test", "a", "1")
            .expect("the write lands");
        storage
            .set("https://example.test", "b", "2")
            .expect("the write lands");
        storage
            .set("https://example.test", "c", "3")
            .expect("the write lands");
        assert_eq!(
            storage
                .keys("https://example.test")
                .expect("the key listing lands"),
            vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
            "keys list in insertion order"
        );
        // An overwrite keeps the key's insertion position ...
        storage
            .set("https://example.test", "b", "22")
            .expect("the overwrite lands");
        assert_eq!(
            storage
                .keys("https://example.test")
                .expect("the key listing lands"),
            vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
            "the overwritten key keeps its position"
        );
        // ... while a remove + re-set re-inserts at the end.
        storage
            .remove("https://example.test", "b")
            .expect("the remove lands");
        storage
            .set("https://example.test", "b", "222")
            .expect("the re-set lands");
        assert_eq!(
            storage
                .keys("https://example.test")
                .expect("the key listing lands"),
            vec!["a".to_owned(), "c".to_owned(), "b".to_owned()],
            "the re-inserted key moves to the end"
        );
    }

    #[test]
    fn should_report_length_and_is_empty_per_origin() {
        let storage = memory();
        assert!(
            storage
                .is_empty("https://example.test")
                .expect("the empty check lands"),
            "a fresh origin is empty"
        );
        storage
            .set("https://example.test", "a", "1")
            .expect("the write lands");
        storage
            .set("https://example.test", "b", "2")
            .expect("the write lands");
        storage
            .set("https://other.test", "a", "x")
            .expect("the write lands");
        assert_eq!(
            storage
                .len("https://example.test")
                .expect("the length lands"),
            2
        );
        assert_eq!(
            storage.len("https://other.test").expect("the length lands"),
            1
        );
        assert!(
            !storage
                .is_empty("https://example.test")
                .expect("the empty check lands")
        );
    }

    #[test]
    fn should_roundtrip_unicode_keys_and_values() {
        let storage = memory();
        storage
            .set("https://exämple.test", "鍵", "値🔑")
            .expect("the unicode write lands");
        assert_eq!(
            storage
                .get("https://exämple.test", "鍵")
                .expect("the read lands"),
            Some("値🔑".to_owned()),
            "unicode keys and values roundtrip"
        );
    }

    #[test]
    fn should_accept_an_empty_string_key() {
        let storage = memory();
        storage
            .set("https://example.test", "", "v")
            .expect("the empty key writes (the browser shape)");
        assert_eq!(
            storage
                .get("https://example.test", "")
                .expect("the read lands"),
            Some("v".to_owned())
        );
        assert_eq!(
            storage
                .keys("https://example.test")
                .expect("the key listing lands"),
            vec!["".to_owned()]
        );
    }

    #[test]
    fn should_list_every_entry_in_insertion_order_when_entries() {
        // The consumer chain's bulk read (D79): the hydration preload
        // takes a whole origin's entries in one call — the rowid order
        // matches `keys` (an overwrite keeps position; a remove + re-set
        // re-inserts at the end).
        let storage = memory();
        assert!(
            storage
                .entries("https://example.test")
                .expect("the listing lands")
                .is_empty(),
            "an unknown origin lists nothing"
        );
        storage
            .set("https://example.test", "a", "1")
            .expect("the first write lands");
        storage
            .set("https://example.test", "b", "2")
            .expect("the second write lands");
        storage
            .set("https://other.test", "x", "9")
            .expect("the other origin's write lands");
        assert_eq!(
            storage
                .entries("https://example.test")
                .expect("the listing lands"),
            vec![
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "2".to_owned()),
            ],
            "the origin's entries list in insertion order"
        );
        // An overwrite keeps the key's position (the rowid contract).
        storage
            .set("https://example.test", "a", "11")
            .expect("the overwrite lands");
        assert_eq!(
            storage
                .entries("https://example.test")
                .expect("the listing lands"),
            vec![
                ("a".to_owned(), "11".to_owned()),
                ("b".to_owned(), "2".to_owned()),
            ],
            "the overwritten entry keeps its position with its new value"
        );
    }

    #[test]
    fn should_record_the_schema_version_when_opened() {
        let storage = memory();
        let version: i64 = storage
            .conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the opened database carries this build's schema version"
        );
    }

    #[test]
    fn should_fail_closed_when_the_database_schema_is_newer() {
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch("PRAGMA user_version = 99")
            .expect("the newer version stamps");
        let error = super::migrate(&conn).expect_err("a newer schema fails closed");
        assert_eq!(
            error,
            StorageError::SchemaVersion(99),
            "the unknown-version error carries the found version"
        );
    }

    /// Whether `conn` carries a table under `name` (the schema-shape reads).
    fn table_exists(conn: &rusqlite::Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            rusqlite::params![name],
            |_| Ok(()),
        )
        .is_ok()
    }

    #[test]
    fn should_create_every_table_when_opened_fresh() {
        let storage = memory();
        assert!(
            table_exists(&storage.conn, "storage_entries"),
            "the v0 entries table lands on a fresh database"
        );
        assert!(
            table_exists(&storage.conn, "visits"),
            "the v2 visits table lands on a fresh database"
        );
        assert!(
            table_exists(&storage.conn, "bookmarks"),
            "the v3 bookmarks table lands on a fresh database"
        );
        assert!(
            table_exists(&storage.conn, "downloads"),
            "the v4 downloads table lands on a fresh database"
        );
        assert!(
            table_exists(&storage.conn, "settings"),
            "the v5 settings table lands on a fresh database"
        );
    }

    #[test]
    fn should_migrate_a_v1_database_when_migrating() {
        // The first migration (the D77 ladder's first rung): a v1-shaped
        // database gains the visits table; its entries survive untouched.
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch(
            "CREATE TABLE storage_entries (
                origin TEXT NOT NULL,
                key    TEXT NOT NULL,
                value  TEXT NOT NULL,
                PRIMARY KEY (origin, key)
            );
            INSERT INTO storage_entries VALUES ('https://example.test', 'a', '1');
            PRAGMA user_version = 1",
        )
        .expect("the v1 shape stamps");
        super::migrate(&conn).expect("the v1 database migrates");
        let version: i64 = conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the migrated database carries this build's version"
        );
        assert!(
            table_exists(&conn, "visits"),
            "the migration adds the visits table"
        );
        let value: String = conn
            .query_row(
                "SELECT value FROM storage_entries WHERE origin = 'https://example.test'",
                rusqlite::params![],
                |row| row.get(0),
            )
            .expect("the entry reads");
        assert_eq!(value, "1", "the v1 entry survives the migration");
    }

    #[test]
    fn should_migrate_a_v2_database_when_migrating() {
        // The second migration (the D139 rung): a v2-shaped database gains
        // the bookmarks table; its entries and visits survive untouched.
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch(
            "CREATE TABLE storage_entries (
                origin TEXT NOT NULL,
                key    TEXT NOT NULL,
                value  TEXT NOT NULL,
                PRIMARY KEY (origin, key)
            );
            CREATE TABLE visits (
                id         TEXT PRIMARY KEY,
                url        TEXT NOT NULL,
                site       TEXT NOT NULL,
                title      TEXT,
                visited_at INTEGER NOT NULL
            );
            INSERT INTO visits VALUES ('id1', 'https://example.test/a', 'example.test', NULL, 1000);
            PRAGMA user_version = 2",
        )
        .expect("the v2 shape stamps");
        super::migrate(&conn).expect("the v2 database migrates");
        let version: i64 = conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the migrated database carries this build's version"
        );
        assert!(
            table_exists(&conn, "bookmarks"),
            "the migration adds the bookmarks table"
        );
        let url: String = conn
            .query_row(
                "SELECT url FROM visits WHERE id = 'id1'",
                rusqlite::params![],
                |row| row.get(0),
            )
            .expect("the visit reads");
        assert_eq!(
            url, "https://example.test/a",
            "the v2 visit survives the migration"
        );
    }

    #[test]
    fn should_migrate_a_v3_database_when_migrating() {
        // The third migration (the D142 rung): a v3-shaped database gains
        // the downloads table; its entries, visits, and bookmarks survive
        // untouched.
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch(
            "CREATE TABLE storage_entries (
                origin TEXT NOT NULL,
                key    TEXT NOT NULL,
                value  TEXT NOT NULL,
                PRIMARY KEY (origin, key)
            );
            CREATE TABLE visits (
                id         TEXT PRIMARY KEY,
                url        TEXT NOT NULL,
                site       TEXT NOT NULL,
                title      TEXT,
                visited_at INTEGER NOT NULL
            );
            CREATE TABLE bookmarks (
                id         TEXT PRIMARY KEY,
                url        TEXT NOT NULL,
                title      TEXT,
                created_at INTEGER NOT NULL
            );
            INSERT INTO storage_entries VALUES ('https://example.test', 'a', '1');
            INSERT INTO visits VALUES ('id1', 'https://example.test/a', 'example.test', NULL, 1000);
            INSERT INTO bookmarks VALUES ('id2', 'https://example.test/b', 'B', 2000);
            PRAGMA user_version = 3",
        )
        .expect("the v3 shape stamps");
        super::migrate(&conn).expect("the v3 database migrates");
        let version: i64 = conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the migrated database carries this build's version"
        );
        assert!(
            table_exists(&conn, "downloads"),
            "the migration adds the downloads table"
        );
        let value: String = conn
            .query_row(
                "SELECT value FROM storage_entries WHERE origin = 'https://example.test'",
                rusqlite::params![],
                |row| row.get(0),
            )
            .expect("the entry reads");
        assert_eq!(value, "1", "the v1 entry survives the migration");
        let bookmark_url: String = conn
            .query_row(
                "SELECT url FROM bookmarks WHERE id = 'id2'",
                rusqlite::params![],
                |row| row.get(0),
            )
            .expect("the bookmark reads");
        assert_eq!(
            bookmark_url, "https://example.test/b",
            "the v3 bookmark survives the migration"
        );
    }

    #[test]
    fn should_migrate_a_v4_database_when_migrating() {
        // The fourth migration (the D160 rung): a v4-shaped database gains
        // the settings table; its entries, visits, bookmarks, and downloads
        // survive untouched.
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch(
            "CREATE TABLE storage_entries (
                origin TEXT NOT NULL,
                key    TEXT NOT NULL,
                value  TEXT NOT NULL,
                PRIMARY KEY (origin, key)
            );
            CREATE TABLE visits (
                id         TEXT PRIMARY KEY,
                url        TEXT NOT NULL,
                site       TEXT NOT NULL,
                title      TEXT,
                visited_at INTEGER NOT NULL
            );
            CREATE TABLE bookmarks (
                id         TEXT PRIMARY KEY,
                url        TEXT NOT NULL,
                title      TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE downloads (
                id             TEXT PRIMARY KEY,
                url            TEXT NOT NULL,
                filename       TEXT NOT NULL,
                state          TEXT NOT NULL,
                bytes_received INTEGER NOT NULL,
                total_bytes    INTEGER,
                created_at     INTEGER NOT NULL,
                completed_at   INTEGER
            );
            INSERT INTO storage_entries VALUES ('https://example.test', 'a', '1');
            INSERT INTO visits VALUES ('id1', 'https://example.test/a', 'example.test', NULL, 1000);
            INSERT INTO bookmarks VALUES ('id2', 'https://example.test/b', 'B', 2000);
            INSERT INTO downloads VALUES ('id3', 'https://example.test/c', 'c.bin', 'Initiated', 0, NULL, 3000, NULL);
            PRAGMA user_version = 4",
        )
        .expect("the v4 shape stamps");
        super::migrate(&conn).expect("the v4 database migrates");
        let version: i64 = conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the migrated database carries this build's version"
        );
        assert!(
            table_exists(&conn, "settings"),
            "the migration adds the settings table"
        );
        let filename: String = conn
            .query_row(
                "SELECT filename FROM downloads WHERE id = 'id3'",
                rusqlite::params![],
                |row| row.get(0),
            )
            .expect("the download reads");
        assert_eq!(filename, "c.bin", "the v4 download survives the migration");
    }

    #[test]
    fn should_pass_through_a_current_database_when_migrating() {
        let conn = rusqlite::Connection::open_in_memory().expect("the raw connection opens");
        conn.execute_batch(&format!("PRAGMA user_version = {}", super::SCHEMA_VERSION))
            .expect("the current version stamps");
        super::migrate(&conn).expect("the current database passes through");
        let version: i64 = conn
            .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
            .expect("the version reads");
        assert_eq!(
            version,
            super::SCHEMA_VERSION as i64,
            "the current version is unchanged"
        );
    }
}
