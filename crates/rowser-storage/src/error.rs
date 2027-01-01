//! The storage error taxonomy (D77): the database-layer failure modes the
//! v0 store can hit, mapped to meaningful messages — the rusqlite types
//! never cross the crate API (the D55 seam discipline).

use std::fmt;

/// A storage failure, mapped from the database layer with context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    /// The database could not be opened, created, or migrated (the message
    /// carries the rendered detail).
    Open(String),
    /// A statement failed (the message carries the operation and the
    /// rendered detail).
    Query(String),
    /// The database carries a schema version newer than this build
    /// understands — fail-closed rather than risk writing under an unknown
    /// schema.
    SchemaVersion(u64),
    /// An id could not be generated (the message carries the rendered
    /// detail — the visit timestamp outside the 48-bit ULID range, or the
    /// randomness source failing; D136).
    Id(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Open(message) => write!(f, "storage open failed: {message}"),
            StorageError::Query(message) => write!(f, "storage query failed: {message}"),
            StorageError::SchemaVersion(version) => {
                write!(
                    f,
                    "storage schema version {version} is newer than this build understands"
                )
            }
            StorageError::Id(message) => write!(f, "storage id generation failed: {message}"),
        }
    }
}

impl std::error::Error for StorageError {}
