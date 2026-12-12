//! Built-in relational SQL drivers for `cairn`.
//!
//! Milestone 1 provides the SQLite driver (`rusqlite` with `bundled` feature).
//! PostgreSQL and MySQL/MariaDB/TiDB drivers will be added in Milestone 2.

pub mod sqlite;

pub use sqlite::SqliteDriver;
