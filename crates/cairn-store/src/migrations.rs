//! Idempotent SQLite schema migrations for `cairn-store`.

use cairn_core::CairnResult;
use rusqlite::Connection;

use crate::map_store_err;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS connection_profiles (
    profile_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    engine TEXT NOT NULL,
    environment TEXT NOT NULL,
    read_only INTEGER NOT NULL DEFAULT 0,
    host TEXT,
    port INTEGER,
    database_name TEXT,
    username TEXT,
    file_path TEXT,
    tls_enabled INTEGER NOT NULL DEFAULT 0,
    ssh_enabled INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS query_history (
    id TEXT PRIMARY KEY,
    profile_id TEXT NOT NULL,
    engine TEXT NOT NULL,
    environment TEXT NOT NULL,
    redacted_sql TEXT NOT NULL,
    status TEXT NOT NULL,
    elapsed_ms INTEGER NOT NULL,
    row_count INTEGER,
    executed_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_query_history_executed_at
    ON query_history(executed_at_ms DESC);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

pub fn run_migrations(conn: &Connection) -> CairnResult<()> {
    conn.execute_batch(MIGRATION_V1).map_err(map_store_err)?;

    let already_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 1)",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(map_store_err)?
        != 0;

    if !already_applied {
        let now = cairn_core::now_epoch_ms() as i64;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at_ms) VALUES (?1, ?2)",
            rusqlite::params![1i64, now],
        )
        .map_err(map_store_err)?;
    }

    Ok(())
}
