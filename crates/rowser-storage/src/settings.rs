//! The settings store (D160 — features.md C11's data layer): one row per
//! recorded setting — the key (the producer layer's vocabulary) and the
//! opaque string value — over the v5 schema's `settings` table. The
//! get/set/remove surface is the data layer the settings page (the
//! listing + the per-setting edit form) rides; the known-keys vocabulary,
//! the value validation, and the consumer wirings (the search engine,
//! the homepage, the theme, the downloads directory) belong to the
//! producer layer (the D77/D139 thin posture — the store trusts its
//! caller).
//!
//! The key is the setting's identity (the D77 KV posture extends: no
//! ULID — the D10 "ULIDs for ids" rule rides the row entities, and a
//! setting is a keyed value, not a row entity). Values ride as opaque
//! strings: normalization and validation belong to the producer layer
//! (the D148 posture — the app's set intercept owns the empty-value
//! normalization).
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (settings survive
//! close/reopen of a file) rides the crate's integration test in
//! `tests/persistence.rs`.

use rusqlite::params;

use crate::store::query_error;
use crate::{Storage, StorageError};

impl Storage {
    /// Returns the value stored under `key`, or `None` when the setting
    /// was never set (or was removed).
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// assert_eq!(
    ///     storage.get_setting("theme").expect("the read lands"),
    ///     None,
    /// );
    /// storage
    ///     .set_setting("theme", "dark")
    ///     .expect("the write lands");
    /// assert_eq!(
    ///     storage.get_setting("theme").expect("the read lands"),
    ///     Some("dark".to_owned()),
    /// );
    /// ```
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, StorageError> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .map(Some)
            .or_else(|error| match error {
                // The absent-setting read is the unset posture (the
                // browser shape — an unset setting reads as None, not
                // an error).
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(query_error("reading the setting", other)),
            })
    }

    /// Stores `value` under `key`, replacing any prior value (the upsert
    /// shape — the D77 KV write extends to the settings table).
    ///
    /// The value rides opaque (the D77/D139 posture — normalization and
    /// validation belong to the producer layer; the D148 shape — the
    /// app's set intercept owns the empty-value normalization).
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![key, value],
            )
            .map_err(|error| query_error("writing the setting", error))?;
        Ok(())
    }

    /// Removes the setting stored under `key`. Idempotent: removing a
    /// setting that was never set (or was already removed) succeeds (the
    /// D139 remove posture — the browser shape).
    pub fn remove_setting(&self, key: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM settings WHERE key = ?1", params![key])
            .map_err(|error| query_error("removing the setting", error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::Storage;

    fn memory() -> Storage {
        Storage::open_in_memory().expect("the in-memory store opens")
    }

    #[test]
    fn should_set_and_get_a_setting_when_set_setting() {
        let storage = memory();
        storage
            .set_setting("search_engine", "https://search.test/?q=")
            .expect("the write lands");
        assert_eq!(
            storage
                .get_setting("search_engine")
                .expect("the read lands")
                .as_deref(),
            Some("https://search.test/?q="),
            "the written value reads back"
        );
    }

    #[test]
    fn should_overwrite_a_setting_when_set_setting_again() {
        let storage = memory();
        storage
            .set_setting("theme", "light")
            .expect("the first write lands");
        storage
            .set_setting("theme", "dark")
            .expect("the second write lands");
        assert_eq!(
            storage
                .get_setting("theme")
                .expect("the read lands")
                .as_deref(),
            Some("dark"),
            "the overwrite replaces the value"
        );
    }

    #[test]
    fn should_read_none_when_the_setting_was_never_set() {
        let storage = memory();
        assert_eq!(
            storage.get_setting("homepage").expect("the read lands"),
            None,
            "the unset setting reads as None"
        );
    }

    #[test]
    fn should_ride_an_empty_value_when_set_setting() {
        // The store stays thin (the D77/D139 posture): the empty value
        // rides as written — the producer layer owns the normalization
        // (the D148 shape — the app's set intercept clears the setting
        // on an empty value).
        let storage = memory();
        storage.set_setting("theme", "").expect("the write lands");
        assert_eq!(
            storage
                .get_setting("theme")
                .expect("the read lands")
                .as_deref(),
            Some(""),
            "the empty value rides as written"
        );
    }

    #[test]
    fn should_remove_a_setting_when_remove_setting() {
        let storage = memory();
        storage
            .set_setting("theme", "dark")
            .expect("the write lands");
        storage.remove_setting("theme").expect("the removal lands");
        assert_eq!(
            storage.get_setting("theme").expect("the read lands"),
            None,
            "the removed setting reads as unset"
        );
    }

    #[test]
    fn should_remove_idempotently_when_the_setting_is_absent() {
        let storage = memory();
        // The D139 remove posture: removing an absent setting succeeds
        // (the browser shape — no error for an already-gone setting).
        storage
            .remove_setting("theme")
            .expect("the absent removal succeeds");
        assert_eq!(
            storage.get_setting("theme").expect("the read lands"),
            None,
            "the setting stays unset"
        );
    }

    #[test]
    fn should_keep_the_other_tables_unaffected_when_setting_operations() {
        // The concerns stay isolated (the D139 sibling shape): the KV
        // store + the visit history + the bookmark store + the download
        // store ride untouched by the settings surfaces.
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the KV write lands");
        storage
            .record_visit("https://example.test/v", "example.test", None, 500)
            .expect("the visit records");
        storage
            .add_bookmark("https://example.test/b", None, 1000)
            .expect("the bookmark adds");
        storage
            .add_download("https://example.test/d", "d.bin", 700)
            .expect("the download adds");
        storage
            .set_setting("theme", "dark")
            .expect("the write lands");
        storage.remove_setting("theme").expect("the removal lands");
        assert_eq!(
            storage.get_setting("theme").expect("the read lands"),
            None,
            "the setting is gone"
        );
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the settings operations"
        );
        assert_eq!(
            storage.visits(10).expect("the listing lands").len(),
            1,
            "the visit history survives the settings operations"
        );
        assert_eq!(
            storage.bookmarks(10).expect("the listing lands").len(),
            1,
            "the bookmark store survives the settings operations"
        );
        assert_eq!(
            storage.downloads(10).expect("the listing lands").len(),
            1,
            "the download store survives the settings operations"
        );
    }
}
