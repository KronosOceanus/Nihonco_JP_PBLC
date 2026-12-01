//! SQLite (WAL mode) persistence, schema migrations, CRUD, and V1 JSON importer.
//!
//! Track A (M1/M3) owns the implementation of `SqliteStudyStore` implementing
//! `crate::traits::StudyStore`.
