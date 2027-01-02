//! The download store (D142 — features.md C6/M14's data layer): one row
//! per recorded download — ULID id (D10), source url, the safe filename
//! the producer layer computed, the lifecycle state, the byte progress,
//! and the host-driven wall times — over the v4 schema's `downloads`
//! table. The add/list/search/update/remove/clear surface is the data
//! layer the download manager + the shelf UI (the later Phase 4 consumer
//! legs) ride; pause/resume, retry, and the open-containing-folder
//! affordances are consumer concerns that stand as recorded refinements.
//!
//! The store stays thin (the D77/D136/D139 posture): urls and filenames
//! are opaque strings — normalization, validation, and the safe-filename
//! handling (M14) belong to the producer layer (the download manager);
//! the wall times are host-driven (the D68 posture — the caller passes
//! `created_at_ms`/`completed_at_ms`). The store records the state the
//! consumer gives it; it does not enforce the state machine's transition
//! legality (the consumer owns it).
//!
//! Tests: the unit tests at the bottom drive an in-memory database (no
//! FS/IO — AGENTS.md); the persistence boundary (downloads survive
//! close/reopen of a file) rides the crate's integration test in
//! `tests/persistence.rs`.

use rusqlite::{Row, params};

use crate::store::query_error;
use crate::{Storage, StorageError, ulid};

/// One recorded download: the data shape the download surfaces read
/// (D142).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    /// The download's ULID id (D10 — the time-sortable 26-char
    /// identifier [`Storage::add_download`] generated for it).
    pub id: String,
    /// The downloaded URL, as recorded (opaque — the store does not parse
    /// or normalize it; the producer layer owns that).
    pub url: String,
    /// The file name as recorded (opaque — the safe-filename handling
    /// (M14) belongs to the producer layer; the store records what it is
    /// given).
    pub filename: String,
    /// The download's lifecycle state (the consumer drives the
    /// transitions; the store records the state it is given).
    pub state: DownloadState,
    /// The bytes received so far (the progress the download manager
    /// records during the transfer).
    pub bytes_received: u64,
    /// The total size in bytes when known (`None` when the server sent no
    /// `Content-Length` — the progress is then indeterminate).
    pub total_bytes: Option<u64>,
    /// The download start time in milliseconds since the Unix epoch (UTC
    /// — the host-driven wall-time shape, the D68 posture).
    pub created_at_ms: u64,
    /// The time the download reached a terminal state, when it did
    /// (`None` while the transfer is in flight — the host-driven wall
    /// time, the D68 posture).
    pub completed_at_ms: Option<u64>,
}

/// The download lifecycle state (D142 — features.md C6). The store
/// records the state the consumer gives it; it does not enforce the state
/// machine's transition legality (the consumer owns it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// The download was initiated but its transfer has not started.
    Initiated,
    /// The transfer is in flight.
    Running,
    /// The transfer finished successfully.
    Completed,
    /// The transfer failed (a network or write error the consumer
    /// recorded).
    Failed,
    /// The consumer cancelled the download.
    Canceled,
}

impl DownloadState {
    /// The lowercase wire vocabulary of the state (the D142 store's TEXT
    /// shape — from-scratch, the D97 from-scratch primitives precedent —
    /// no external serialization). The public seam (leg 171 — D179): the
    /// control plane's downloads JSON rides the same tokens the store
    /// writes, so the vocabulary has a single source.
    pub fn as_str(&self) -> &'static str {
        match self {
            DownloadState::Initiated => "initiated",
            DownloadState::Running => "running",
            DownloadState::Completed => "completed",
            DownloadState::Failed => "failed",
            DownloadState::Canceled => "canceled",
        }
    }

    /// Maps a stored TEXT state back onto the enum. Fail-closed (the D56
    /// tamper class): an unknown state string is a [`StorageError::Query`]
    /// — the store never guesses a state it does not know.
    fn from_db_str(value: &str) -> Result<Self, StorageError> {
        match value {
            "initiated" => Ok(DownloadState::Initiated),
            "running" => Ok(DownloadState::Running),
            "completed" => Ok(DownloadState::Completed),
            "failed" => Ok(DownloadState::Failed),
            "canceled" => Ok(DownloadState::Canceled),
            other => Err(StorageError::Query(format!(
                "reading the downloads: the stored state {other:?} is unknown"
            ))),
        }
    }
}

impl Storage {
    /// Records a download of `url` to `filename` (initiated at
    /// `created_at_ms` since the Unix epoch) and returns the new
    /// download's ULID id (D10).
    ///
    /// Fail-closed (the D36 posture): a `created_at_ms` at or beyond the
    /// 48-bit ULID range is a [`StorageError::Id`] and stores nothing.
    /// Url/filename validation and the safe-filename handling (M14)
    /// belong to the producer layer (the D77 posture — the store trusts
    /// its caller).
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// let id = storage
    ///     .add_download("https://example.test/file.bin", "file.bin", 1000)
    ///     .expect("the download adds");
    /// assert_eq!(id.len(), 26);
    /// ```
    pub fn add_download(
        &self,
        url: &str,
        filename: &str,
        created_at_ms: u64,
    ) -> Result<String, StorageError> {
        let id = ulid::generate(created_at_ms)?;
        // The generate gate caps the timestamp below 2^48, so the SQLite
        // INTEGER binding cannot overflow; the conversion still fails
        // closed rather than assume.
        let created_at = i64::try_from(created_at_ms).map_err(|error| {
            StorageError::Query(format!(
                "adding the download: the timestamp is unbindable: {error}"
            ))
        })?;
        self.conn
            .execute(
                "INSERT INTO downloads \
                 (id, url, filename, state, bytes_received, total_bytes, created_at, completed_at) \
                 VALUES (?1, ?2, ?3, ?4, 0, NULL, ?5, NULL)",
                params![
                    id,
                    url,
                    filename,
                    DownloadState::Initiated.as_str(),
                    created_at
                ],
            )
            .map_err(|error| query_error("adding the download", error))?;
        Ok(id)
    }

    /// Lists at most `limit` downloads, newest-first by creation time (a
    /// same-millisecond tie reads by insertion order — the later-added
    /// download is newer). A `limit` of zero lists nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// let storage = rowser_storage::Storage::open_in_memory()
    ///     .expect("the in-memory store opens");
    /// storage
    ///     .add_download("https://example.test/a", "a", 1000)
    ///     .expect("the first download adds");
    /// storage
    ///     .add_download("https://example.test/b", "b", 2000)
    ///     .expect("the second download adds");
    /// let downloads = storage.downloads(10).expect("the listing lands");
    /// assert_eq!(downloads.len(), 2);
    /// assert_eq!(downloads[0].filename, "b", "newest-first");
    /// ```
    pub fn downloads(&self, limit: usize) -> Result<Vec<Download>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "listing the downloads: the limit is out of range: {error}"
            ))
        })?;
        self.query_downloads(
            "SELECT id, url, filename, state, bytes_received, total_bytes, created_at, \
             completed_at FROM downloads \
             ORDER BY created_at DESC, rowid DESC LIMIT ?1",
            params![limit],
        )
    }

    /// Lists at most `limit` downloads whose url or filename contains
    /// `query` as a literal substring (ASCII case-insensitive — SQLite's
    /// `lower` covers ASCII only; a non-ASCII case-insensitive match is a
    /// recorded refinement), newest-first like [`Storage::downloads`]. An
    /// empty query matches every download (the browser shape — the D139
    /// bookmark-search posture extends; the filename rides the url as the
    /// searchable second field — downloads carry no title).
    pub fn search_downloads(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Download>, StorageError> {
        let limit = i64::try_from(limit).map_err(|error| {
            StorageError::Query(format!(
                "searching the downloads: the limit is out of range: {error}"
            ))
        })?;
        self.query_downloads(
            "SELECT id, url, filename, state, bytes_received, total_bytes, created_at, \
             completed_at FROM downloads \
             WHERE instr(lower(url), lower(?1)) > 0 \
                OR instr(lower(filename), lower(?1)) > 0 \
             ORDER BY created_at DESC, rowid DESC LIMIT ?2",
            params![query, limit],
        )
    }

    /// Reads the download with id `id` (the D142 surface's single-row
    /// sibling — leg 147's retry affordance reads the row to gate the
    /// re-drive on the recorded state). `Ok(None)` when the id was never
    /// added (or was already removed — the consumer owns the id's
    /// validity, the D77/D139 posture extends). The row's fields fail
    /// closed like every listing read (the D56 tamper class rides the
    /// shared projection).
    pub fn download(&self, id: &str) -> Result<Option<Download>, StorageError> {
        let mut downloads = self.query_downloads(
            "SELECT id, url, filename, state, bytes_received, total_bytes, created_at, \
             completed_at FROM downloads WHERE id = ?1",
            params![id],
        )?;
        Ok(downloads.pop())
    }

    /// Records download `id`'s state and progress: `state` rides as the
    /// new lifecycle state, `bytes_received`/`total_bytes` as the byte
    /// progress, and `completed_at_ms` as the terminal time (`None` while
    /// the transfer is in flight). The store does not enforce the state
    /// machine's transition legality — the consumer owns it (the thin
    /// posture).
    ///
    /// Idempotent on an absent id (the D77/D139 idempotent-write posture
    /// extends): updating a download that was never added (or was already
    /// removed) is a no-op that succeeds — the consumer owns the id's
    /// validity.
    pub fn update_download(
        &self,
        id: &str,
        state: DownloadState,
        bytes_received: u64,
        total_bytes: Option<u64>,
        completed_at_ms: Option<u64>,
    ) -> Result<(), StorageError> {
        let bytes = i64::try_from(bytes_received).map_err(|error| {
            StorageError::Query(format!(
                "updating the download: the byte count is unbindable: {error}"
            ))
        })?;
        let total = match total_bytes {
            Some(total) => Some(i64::try_from(total).map_err(|error| {
                StorageError::Query(format!(
                    "updating the download: the total size is unbindable: {error}"
                ))
            })?),
            None => None,
        };
        let completed = match completed_at_ms {
            Some(at) => Some(i64::try_from(at).map_err(|error| {
                StorageError::Query(format!(
                    "updating the download: the completion time is unbindable: {error}"
                ))
            })?),
            None => None,
        };
        self.conn
            .execute(
                "UPDATE downloads \
                 SET state = ?2, bytes_received = ?3, total_bytes = ?4, completed_at = ?5 \
                 WHERE id = ?1",
                params![id, state.as_str(), bytes, total, completed],
            )
            .map_err(|error| query_error("updating the download", error))?;
        Ok(())
    }

    /// Renames the download with id `id` to `filename`. The producer
    /// layer calls this when the response's `Content-Disposition`
    /// supplies a filename that differs from the provisional name
    /// recorded at initiation (the row is the shelf's record — the
    /// display name should be the effective one).
    ///
    /// Idempotent on an absent id (the D77/D139 idempotent-write posture
    /// extends): renaming a download that was never added (or was already
    /// removed) is a no-op that succeeds — the UPDATE affects zero rows.
    pub fn rename_download(&self, id: &str, filename: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE downloads SET filename = ?2 WHERE id = ?1",
                params![id, filename],
            )
            .map_err(|error| query_error("renaming the download", error))?;
        Ok(())
    }

    /// Removes the download with id `id`. Idempotent: removing a download
    /// that was never added (or was already removed) succeeds (the
    /// browser shape — the KV-remove/clear posture extends).
    pub fn remove_download(&self, id: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM downloads WHERE id = ?1", params![id])
            .map_err(|error| query_error("removing the download", error))?;
        Ok(())
    }

    /// Removes every recorded download. The key-value store, the visit
    /// history, and the bookmark store are untouched (the concerns stay
    /// isolated — D77 vs D136 vs D139 vs D142; the D138 history-clear
    /// sibling shape).
    pub fn clear_downloads(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM downloads", params![])
            .map_err(|error| query_error("clearing the download shelf", error))?;
        Ok(())
    }

    /// Runs a download-shaped query (the `id, url, filename, state,
    /// bytes_received, total_bytes, created_at, completed_at`
    /// projection) and maps the rows onto [`Download`]s — the
    /// negative-timestamp / negative-count reads fail closed (the D56
    /// tamper class: the stored values are always non-negative under the
    /// bind gates) and an unknown state string fails closed (the D56
    /// tamper class).
    fn query_downloads(
        &self,
        sql: &str,
        arguments: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Download>, StorageError> {
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|error| query_error("preparing the download listing", error))?;
        let rows = statement
            .query_map(arguments, |row: &Row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            })
            .map_err(|error| query_error("listing the downloads", error))?;
        let raw = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| query_error("reading the downloads", error))?;
        raw.into_iter()
            .map(
                |(id, url, filename, state, bytes, total, created_at, completed)| {
                    Ok(Download {
                        id,
                        url,
                        filename,
                        state: DownloadState::from_db_str(&state)?,
                        bytes_received: u64::try_from(bytes).map_err(|error| {
                            StorageError::Query(format!(
                                "reading the downloads: the byte count is out of range: {error}"
                            ))
                        })?,
                        total_bytes: match total {
                            Some(total) => Some(u64::try_from(total).map_err(|error| {
                                StorageError::Query(format!(
                                    "reading the downloads: the total size is out of range: {error}"
                                ))
                            })?),
                            None => None,
                        },
                        created_at_ms: u64::try_from(created_at).map_err(|error| {
                            StorageError::Query(format!(
                                "reading the downloads: the download time is out of range: {error}"
                            ))
                        })?,
                        completed_at_ms: match completed {
                            Some(at) => Some(u64::try_from(at).map_err(|error| {
                                StorageError::Query(format!(
                                    "reading the downloads: the completion time is out of range: {error}"
                                ))
                            })?),
                            None => None,
                        },
                    })
                },
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::{DownloadState, Storage};

    fn memory() -> Storage {
        Storage::open_in_memory().expect("the in-memory store opens")
    }

    fn add(storage: &Storage, url: &str, filename: &str, at: u64) -> String {
        storage
            .add_download(url, filename, at)
            .expect("the download adds")
    }

    #[test]
    fn should_add_a_download_and_return_its_id_when_add_download() {
        let storage = memory();
        let id = add(&storage, "https://example.test/file.bin", "file.bin", 1000);
        assert_eq!(id.len(), 26, "the id is a 26-char ULID");
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(downloads.len(), 1, "the added download reads back");
        assert_eq!(downloads[0].id, id, "the returned id is the download's id");
        assert_eq!(downloads[0].url, "https://example.test/file.bin");
        assert_eq!(downloads[0].filename, "file.bin");
        assert_eq!(
            downloads[0].state,
            DownloadState::Initiated,
            "a fresh download starts initiated"
        );
        assert_eq!(
            downloads[0].bytes_received, 0,
            "a fresh download has no bytes"
        );
        assert_eq!(
            downloads[0].total_bytes, None,
            "a fresh download knows no total"
        );
        assert_eq!(downloads[0].created_at_ms, 1000);
        assert_eq!(
            downloads[0].completed_at_ms, None,
            "a fresh download has not completed"
        );
    }

    #[test]
    fn should_store_the_filename_verbatim_when_add_download() {
        // The safe-filename handling (M14) is the producer layer's
        // concern; the store records the filename as given (the D77
        // opaque-strings posture extends to the filename).
        let storage = memory();
        add(
            &storage,
            "https://example.test/a",
            "../weird name.txt",
            1000,
        );
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(downloads[0].filename, "../weird name.txt");
    }

    #[test]
    fn should_list_downloads_newest_first_when_downloads() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://example.test/c", "c", 1500);
        add(&storage, "https://example.test/b", "b", 2000);
        let names: Vec<String> = storage
            .downloads(10)
            .expect("the listing lands")
            .into_iter()
            .map(|download| download.filename)
            .collect();
        assert_eq!(
            names,
            vec!["b".to_owned(), "c".to_owned(), "a".to_owned()],
            "the listing runs newest-first by creation time"
        );
    }

    #[test]
    fn should_cut_the_listing_at_the_limit_when_downloads() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://example.test/b", "b", 2000);
        add(&storage, "https://example.test/c", "c", 3000);
        let downloads = storage.downloads(2).expect("the listing lands");
        assert_eq!(downloads.len(), 2, "the limit cuts the listing");
        assert_eq!(downloads[0].filename, "c", "the newest survives the cut");
        assert_eq!(downloads[1].filename, "b");
    }

    #[test]
    fn should_list_nothing_when_limit_is_zero() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        assert!(
            storage.downloads(0).expect("the listing lands").is_empty(),
            "a zero limit lists nothing"
        );
    }

    #[test]
    fn should_break_same_millisecond_ties_by_insertion_when_downloads() {
        let storage = memory();
        add(&storage, "https://example.test/first", "first", 1000);
        add(&storage, "https://example.test/second", "second", 1000);
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(
            downloads[0].filename, "second",
            "the later-added same-millisecond download reads as newer"
        );
        assert_eq!(downloads[1].filename, "first");
    }

    #[test]
    fn should_search_by_url_substring_when_search_downloads() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://other.test/b", "b", 2000);
        let found = storage
            .search_downloads("example", 10)
            .expect("the search lands");
        assert_eq!(found.len(), 1, "only the matching url rides");
        assert_eq!(found[0].filename, "a");
    }

    #[test]
    fn should_search_by_filename_substring_when_search_downloads() {
        // The filename rides the url as the searchable second field (the
        // bookmark search's title slot — downloads carry no title).
        let storage = memory();
        add(&storage, "https://example.test/a", "report.pdf", 1000);
        add(&storage, "https://example.test/b", "image.png", 2000);
        let found = storage
            .search_downloads("report", 10)
            .expect("the search lands");
        assert_eq!(found.len(), 1, "only the matching filename rides");
        assert_eq!(found[0].url, "https://example.test/a");
    }

    #[test]
    fn should_search_case_insensitively_when_search_downloads() {
        // The ASCII case-insensitive match (the D139 bookmark-search
        // shape — SQLite's `lower` covers ASCII only; a non-ASCII
        // case-insensitive match is a recorded refinement).
        let storage = memory();
        add(&storage, "https://example.test/Rust", "Guide.PDF", 1000);
        for query in ["rust", "RUST", "Rust", "guide", "GUIDE"] {
            let found = storage
                .search_downloads(query, 10)
                .expect("the search lands");
            assert_eq!(
                found.len(),
                1,
                "the query {query:?} matches case-insensitively"
            );
        }
    }

    #[test]
    fn should_match_every_download_when_the_query_is_empty() {
        // The empty query matches every download (the browser shape —
        // the D139 bookmark-search posture extends).
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://example.test/b", "b", 2000);
        let found = storage.search_downloads("", 10).expect("the search lands");
        assert_eq!(found.len(), 2, "the empty query matches every download");
    }

    #[test]
    fn should_not_match_when_no_download_contains_the_query() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        let found = storage
            .search_downloads("zzz", 10)
            .expect("the search lands");
        assert!(found.is_empty(), "no download matches the query");
    }

    #[test]
    fn should_cut_the_search_at_the_limit_when_search_downloads() {
        // The limit cuts the search newest-first (the D142 listing
        // posture extends to the search).
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://example.test/b", "b", 2000);
        add(&storage, "https://example.test/c", "c", 3000);
        let found = storage
            .search_downloads("example", 2)
            .expect("the search lands");
        assert_eq!(found.len(), 2, "the limit cuts the search");
        assert_eq!(found[0].filename, "c", "the newest survives the cut");
        assert_eq!(found[1].filename, "b");
    }

    #[test]
    fn should_record_a_state_transition_when_update_download() {
        let storage = memory();
        let id = add(&storage, "https://example.test/a", "a", 1000);
        storage
            .update_download(&id, DownloadState::Running, 512, Some(1024), None)
            .expect("the running transition lands");
        storage
            .update_download(&id, DownloadState::Completed, 1024, Some(1024), Some(2000))
            .expect("the completed transition lands");
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(
            downloads[0].state,
            DownloadState::Completed,
            "the terminal state rides"
        );
        assert_eq!(downloads[0].bytes_received, 1024);
        assert_eq!(downloads[0].total_bytes, Some(1024));
        assert_eq!(downloads[0].completed_at_ms, Some(2000));
    }

    #[test]
    fn should_record_progress_without_a_total_when_update_download() {
        let storage = memory();
        let id = add(&storage, "https://example.test/a", "a", 1000);
        storage
            .update_download(&id, DownloadState::Running, 256, None, None)
            .expect("the progress write lands");
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(downloads[0].bytes_received, 256);
        assert_eq!(
            downloads[0].total_bytes, None,
            "an unknown total stays unknown"
        );
        assert_eq!(
            downloads[0].state,
            DownloadState::Running,
            "the running state rides"
        );
    }

    #[test]
    fn should_roundtrip_every_state_when_update_then_read() {
        let storage = memory();
        let id = add(&storage, "https://example.test/a", "a", 1000);
        let states = [
            DownloadState::Initiated,
            DownloadState::Running,
            DownloadState::Completed,
            DownloadState::Failed,
            DownloadState::Canceled,
        ];
        for state in states {
            storage
                .update_download(&id, state.clone(), 0, None, None)
                .expect("the state write lands");
            let downloads = storage.downloads(10).expect("the listing lands");
            assert_eq!(downloads[0].state, state, "the state roundtrips");
        }
    }

    #[test]
    fn should_succeed_when_updating_an_absent_download() {
        // The D77/D139 idempotent-write posture extends: updating a
        // download that was never added (or was already removed) is a
        // no-op that succeeds — the consumer owns the id's validity.
        let storage = memory();
        storage
            .update_download(
                "01JR0000000000000000000000",
                DownloadState::Completed,
                0,
                None,
                Some(1000),
            )
            .expect("the absent update succeeds (no-op)");
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "the listing stays empty"
        );
    }

    #[test]
    fn should_rename_a_download_when_rename_download() {
        // The producer layer corrects the row's filename when the
        // response's `Content-Disposition` supplies a name that differs
        // from the provisional name recorded at initiation (the D154
        // shape — the store is the record, the shelf the surface).
        let storage = memory();
        let id = add(&storage, "https://example.test/a", "provisional.bin", 1000);
        storage
            .rename_download(&id, "server-name.bin")
            .expect("the rename lands");
        let downloads = storage.downloads(10).expect("the listing lands");
        assert_eq!(
            downloads[0].filename, "server-name.bin",
            "the renamed filename reads back"
        );
        assert_eq!(
            downloads[0].url, "https://example.test/a",
            "the url is untouched by the rename"
        );
        assert_eq!(
            downloads[0].state,
            DownloadState::Initiated,
            "the state is untouched by the rename"
        );
    }

    #[test]
    fn should_succeed_when_renaming_an_absent_download() {
        // The D77/D139 idempotent-write posture extends: renaming a
        // download that was never added (or was already removed) is a
        // no-op that succeeds (the UPDATE affects zero rows).
        let storage = memory();
        storage
            .rename_download("01JR0000000000000000000000", "whatever.bin")
            .expect("the absent rename succeeds (no-op)");
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "the listing stays empty"
        );
    }

    #[test]
    fn should_read_a_download_by_id_when_download() {
        // The read-by-id surface (leg 147 — the retry affordance's row
        // read): the consumer gates on the row's recorded state/url before
        // re-driving the transfer, so the store gains the single-row read
        // (the D142 surface's sibling; the listing/search shapes stay).
        let storage = memory();
        let keep = add(&storage, "https://example.test/keep", "keep", 1000);
        let drop = add(&storage, "https://example.test/drop", "drop", 2000);
        let found = storage.download(&drop).expect("the read succeeds");
        let found = found.expect("the download exists");
        assert_eq!(found.id, drop);
        assert_eq!(found.url, "https://example.test/drop");
        assert_eq!(found.filename, "drop");
        assert_eq!(found.state, DownloadState::Initiated);
        assert_eq!(found.created_at_ms, 2000);
        let other = storage.download(&keep).expect("the read succeeds");
        assert_eq!(
            other.expect("the other download exists").filename,
            "keep",
            "the id decides the row"
        );
    }

    #[test]
    fn should_return_none_when_the_download_is_absent() {
        // The absent-id read (the D77/D139 idempotent-read posture
        // extends): an id that was never added (or was already removed)
        // reads `None` — the consumer owns the id's validity.
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        assert!(
            storage
                .download("01JR0000000000000000000000")
                .expect("the read succeeds")
                .is_none(),
            "the absent id reads none"
        );
        let id = storage
            .downloads(10)
            .expect("the listing lands")
            .remove(0)
            .id;
        storage.remove_download(&id).expect("the removal lands");
        assert!(
            storage.download(&id).expect("the read succeeds").is_none(),
            "the removed id reads none"
        );
    }

    #[test]
    fn should_remove_a_download_when_remove_download() {
        let storage = memory();
        add(&storage, "https://example.test/keep", "keep", 1000);
        let drop = add(&storage, "https://example.test/drop", "drop", 2000);
        storage.remove_download(&drop).expect("the removal lands");
        let names: Vec<String> = storage
            .downloads(10)
            .expect("the listing lands")
            .into_iter()
            .map(|download| download.filename)
            .collect();
        assert_eq!(
            names,
            vec!["keep".to_owned()],
            "only the removed download is gone"
        );
    }

    #[test]
    fn should_remove_idempotently_when_the_download_is_absent() {
        let storage = memory();
        storage
            .remove_download("01JR0000000000000000000000")
            .expect("the absent removal succeeds");
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "the listing stays empty"
        );
    }

    #[test]
    fn should_clear_every_download_when_clear_downloads() {
        let storage = memory();
        add(&storage, "https://example.test/a", "a", 1000);
        add(&storage, "https://other.test/b", "b", 2000);
        storage.clear_downloads().expect("the clear lands");
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "every download is gone"
        );
    }

    #[test]
    fn should_keep_the_other_tables_unaffected_when_clear_downloads() {
        // The concerns stay isolated (the D138 history-clear sibling
        // shape): the KV store + the visit history + the bookmark store
        // ride untouched by the download clear.
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the KV write lands");
        storage
            .record_visit("https://example.test/v", "example.test", None, 500)
            .expect("the visit records");
        storage
            .add_bookmark("https://example.test/b", None, 600)
            .expect("the bookmark adds");
        add(&storage, "https://example.test/a", "a", 1000);
        storage.clear_downloads().expect("the clear lands");
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "every download is gone"
        );
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the download clear"
        );
        assert_eq!(
            storage.visits(10).expect("the listing lands").len(),
            1,
            "the visit history survives the download clear"
        );
        assert_eq!(
            storage.bookmarks(10).expect("the listing lands").len(),
            1,
            "the bookmark store survives the download clear"
        );
    }

    #[test]
    fn should_keep_the_other_tables_unaffected_when_download_operations() {
        // The concerns stay isolated (D77 vs D136 vs D139 vs D142): the
        // KV store + the visit history + the bookmark store ride
        // untouched by the download surfaces.
        let storage = memory();
        storage
            .set("https://example.test", "token", "abc")
            .expect("the KV write lands");
        storage
            .record_visit("https://example.test/v", "example.test", None, 500)
            .expect("the visit records");
        storage
            .add_bookmark("https://example.test/b", None, 600)
            .expect("the bookmark adds");
        let id = add(&storage, "https://example.test/a", "a", 1000);
        storage.remove_download(&id).expect("the removal lands");
        assert_eq!(
            storage
                .get("https://example.test", "token")
                .expect("the read lands"),
            Some("abc".to_owned()),
            "the KV store survives the download operations"
        );
        assert_eq!(
            storage.visits(10).expect("the listing lands").len(),
            1,
            "the visit history survives the download operations"
        );
        assert_eq!(
            storage.bookmarks(10).expect("the listing lands").len(),
            1,
            "the bookmark store survives the download operations"
        );
    }

    #[test]
    fn should_map_the_state_vocabulary_when_the_wire_token_rides() {
        // The control plane's downloads JSON rides the store's own state
        // vocabulary (leg 171 — D179): the lowercase tokens are the single
        // source (the D142 wire shape promoted to the public seam).
        assert_eq!(DownloadState::Initiated.as_str(), "initiated");
        assert_eq!(DownloadState::Running.as_str(), "running");
        assert_eq!(DownloadState::Completed.as_str(), "completed");
        assert_eq!(DownloadState::Failed.as_str(), "failed");
        assert_eq!(DownloadState::Canceled.as_str(), "canceled");
    }

    #[test]
    fn should_fail_closed_when_the_download_timestamp_overflows_the_ulid_range() {
        let storage = memory();
        let error = storage
            .add_download("https://example.test/a", "a", 1u64 << 48)
            .expect_err("the overflow fails closed");
        assert!(
            matches!(error, crate::StorageError::Id(_)),
            "the range gate reports as an id-generation failure: {error}"
        );
        assert!(
            storage.downloads(10).expect("the listing lands").is_empty(),
            "the failed add stores nothing"
        );
    }
}
