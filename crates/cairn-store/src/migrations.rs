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

const MIGRATION_V2: &str = r#"
CREATE TABLE IF NOT EXISTS schema_cache (
    profile_id TEXT PRIMARY KEY,
    schema_json TEXT NOT NULL,
    cached_at_ms INTEGER NOT NULL,
    ttl_secs INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ssh_known_hosts (
    host_port TEXT PRIMARY KEY,
    key_type TEXT NOT NULL,
    sha256_fingerprint TEXT NOT NULL,
    verified_at_ms INTEGER NOT NULL
);
"#;

fn record_version_if_missing(conn: &Connection, version: i64) -> CairnResult<()> {
    let already_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
            rusqlite::params![version],
            |row| row.get::<_, i64>(0),
        )
        .map_err(map_store_err)?
        != 0;

    if !already_applied {
        let now = cairn_core::now_epoch_ms() as i64;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at_ms) VALUES (?1, ?2)",
            rusqlite::params![version, now],
        )
        .map_err(map_store_err)?;
    }

    Ok(())
}

fn apply_version(conn: &Connection, version: i64, sql: &str) -> CairnResult<()> {
    conn.execute_batch(sql).map_err(map_store_err)?;
    record_version_if_missing(conn, version)
}

fn table_has_column(conn: &Connection, table: &str, column: &str) -> CairnResult<bool> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(map_store_err)?;
    let cols = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(map_store_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_store_err)?;
    Ok(cols.iter().any(|c| c.eq_ignore_ascii_case(column)))
}

fn apply_migration_v3(conn: &Connection) -> CairnResult<()> {
    if !table_has_column(conn, "connection_profiles", "extra_options_json")? {
        conn.execute(
            "ALTER TABLE connection_profiles ADD COLUMN extra_options_json TEXT",
            [],
        )
        .map_err(map_store_err)?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_query_history_profile_executed \
         ON query_history(profile_id, executed_at_ms DESC)",
        [],
    )
    .map_err(map_store_err)?;
    record_version_if_missing(conn, 3)
}

const MIGRATION_V4: &str = r#"
CREATE TABLE IF NOT EXISTS saved_queries (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT,
    folder TEXT,
    engine TEXT,
    profile_id TEXT,
    paradigm TEXT NOT NULL DEFAULT 'relational',
    query_text TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    params_schema_json TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_saved_queries_folder_updated
    ON saved_queries(folder, updated_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_saved_queries_profile_updated
    ON saved_queries(profile_id, updated_at_ms DESC);
"#;

fn apply_migration_v5(conn: &Connection) -> CairnResult<()> {
    if !table_has_column(conn, "connection_profiles", "cloud_auth_json")? {
        conn.execute(
            "ALTER TABLE connection_profiles ADD COLUMN cloud_auth_json TEXT",
            [],
        )
        .map_err(map_store_err)?;
    }
    record_version_if_missing(conn, 5)
}

pub fn run_migrations(conn: &Connection) -> CairnResult<()> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(map_store_err)?;

    let res = (|| {
        apply_version(conn, 1, MIGRATION_V1)?;
        apply_version(conn, 2, MIGRATION_V2)?;
        apply_migration_v3(conn)?;
        apply_version(conn, 4, MIGRATION_V4)?;
        apply_migration_v5(conn)?;
        Ok(())
    })();

    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT").map_err(map_store_err)?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}
