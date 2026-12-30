//! The origin-scoped key-value store (D77): the `localStorage`/
//! `sessionStorage` data shape — entries keyed by (origin, key) with
//! opaque string values — over a versioned SQLite schema.
//!
//! v0 scope: the store itself. The realm-side `localStorage`/
//! `sessionStorage` globals and the app's profile-directory wiring are
//! recorded follow-ups (the D77 refinement list). Origin strings are
//! opaque keys here: normalization and validation belong to the layer
//! that produces origins (the navigation/realm wiring), not to the store.
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (entries survive
//! close/reopen of a file) is the crate's one integration test in
//! `tests/persistence.rs`.

use std::path::Path;

use rusqlite::{Connection, params};

use crate::StorageError;

/// The schema version this build writes and understands. Bumped by a
/// migration leg; a database stamped higher fails closed
/// ([`StorageError::SchemaVersion`]).
pub(crate) const SCHEMA_VERSION: u64 = 1;

/// The v0 table: origin-scoped entries. The `(origin, key)` primary key
/// doubles as the upsert's conflict target; the rowid keeps insertion
/// order observable through [`Storage::keys`].
const CREATE_ENTRIES_TABLE: &str = "CREATE TABLE IF NOT EXISTS storage_entries (
    origin TEXT NOT NULL,
    key    TEXT NOT NULL,
    value  TEXT NOT NULL,
    PRIMARY KEY (origin, key)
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
    conn: Connection,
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
fn query_error(operation: &str, error: rusqlite::Error) -> StorageError {
    StorageError::Query(format!("{operation}: {error}"))
}

/// Brings `conn` to [`SCHEMA_VERSION`]: fresh connections get the v0
/// table, current ones pass through, and a newer schema fails closed
/// rather than risk writing under an unknown shape.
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
    if version < SCHEMA_VERSION as i64 {
        conn.execute_batch(CREATE_ENTRIES_TABLE)
            .map_err(|error| StorageError::Open(format!("creating the schema: {error}")))?;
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
}
