//! SQLite (WAL mode) persistence, versioned schema migrations, CRUD, and (M3) V1 JSON importer.
//!
//! Track A owns this module. [`SqliteStudyStore`] is the production implementation of
//! [`crate::traits::StudyStore`]; M0's `InMemoryStudyStore` remains available for mock wiring.
//!
//! Storage layout:
//! - `nihonco.db` — SQLite 3 in WAL mode (`word_progress`, `daily_batches`, `pattern_progress`,
//!   `memory_profile`, `memory_episodes`, `enrich_cache`, `conv_logs`, `asr_logs`).
//! - `schema_migrations` — applied migration versions with SQL checksums (tamper detection).
//!
//! Zero desktop dependencies: only `rusqlite` (bundled SQLite C amalgamation) and `serde`.

mod schema;
mod store;
pub mod v1_import;

pub use schema::latest_schema_version;
pub(crate) use store::recent_episode_duplicate;
pub use store::{AsrLogEntry, BatchKind, DailyBatchRecord, SqliteStudyStore};

#[cfg(test)]
mod tests;
