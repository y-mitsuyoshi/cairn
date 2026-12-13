//! Repository for automatically redacted query execution history with bounded retention.

use std::sync::{Arc, Mutex};

use cairn_core::{now_epoch_ms, CairnError, CairnResult, EngineId, EnvironmentTag, Redactor};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::map_store_err;

/// Maximum number of history entries retained automatically on insert.
pub const MAX_HISTORY_ENTRIES: usize = 5_000;

/// Maximum byte size persisted for a single redacted history SQL statement (256 KiB).
pub const MAX_HISTORY_SQL_BYTES: usize = 256 * 1024;
const MAX_HISTORY_STATUS_BYTES: usize = 64;

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Uuid,
    pub profile_id: Uuid,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub redacted_sql: String,
    pub status: String,
    pub elapsed_ms: u64,
    pub row_count: Option<u64>,
    pub executed_at_ms: u64,
}

type RawHistoryTuple = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    Option<i64>,
    i64,
);

pub struct HistoryRepo {
    conn: Arc<Mutex<Connection>>,
}

impl HistoryRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Persist a query execution entry after unconditionally applying `Redactor::redact`,
    /// automatically pruning entries beyond `MAX_HISTORY_ENTRIES` (5,000 rows).
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        profile_id: Uuid,
        engine: EngineId,
        environment: EnvironmentTag,
        raw_sql: &str,
        status: &str,
        elapsed_ms: u64,
        row_count: Option<u64>,
    ) -> CairnResult<HistoryEntry> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let id = Uuid::new_v4();
        let bounded_raw = truncate_utf8_bytes(raw_sql, MAX_HISTORY_SQL_BYTES * 2);
        let redacted_full = Redactor::redact(bounded_raw);
        let redacted_sql = if redacted_full.len() > MAX_HISTORY_SQL_BYTES {
            let prefix = truncate_utf8_bytes(&redacted_full, MAX_HISTORY_SQL_BYTES);
            format!("{prefix}...[truncated]")
        } else {
            redacted_full
        };
        let bounded_status = truncate_utf8_bytes(status.trim(), MAX_HISTORY_STATUS_BYTES);
        let executed_at_ms = now_epoch_ms();
        let engine_json = serde_json::to_string(&engine)?;
        let env_json = serde_json::to_string(&environment)?;

        guard
            .execute(
                "INSERT INTO query_history (
                    id, profile_id, engine, environment, redacted_sql,
                    status, elapsed_ms, row_count, executed_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id.to_string(),
                    profile_id.to_string(),
                    engine_json,
                    env_json,
                    redacted_sql,
                    bounded_status,
                    elapsed_ms as i64,
                    row_count.map(|r| r as i64),
                    executed_at_ms as i64,
                ],
            )
            .map_err(map_store_err)?;

        prune_locked(&guard, MAX_HISTORY_ENTRIES)?;

        Ok(HistoryEntry {
            id,
            profile_id,
            engine,
            environment,
            redacted_sql,
            status: bounded_status.to_string(),
            elapsed_ms,
            row_count,
            executed_at_ms,
        })
    }

    pub fn list_recent(&self, limit: usize) -> CairnResult<Vec<HistoryEntry>> {
        self.list_filtered(None, None, limit)
    }

    /// List recent history entries with optional `profile_id` and case-insensitive substring filter.
    pub fn list_filtered(
        &self,
        profile_id: Option<Uuid>,
        search: Option<&str>,
        limit: usize,
    ) -> CairnResult<Vec<HistoryEntry>> {
        let limit = limit.min(MAX_HISTORY_ENTRIES);
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let search_pattern = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(build_like_pattern);

        let rows: Vec<RawHistoryTuple> = match (profile_id, search_pattern) {
            (None, None) => {
                let mut stmt = guard
                    .prepare(
                        "SELECT id, profile_id, engine, environment, redacted_sql,
                                status, elapsed_ms, row_count, executed_at_ms
                         FROM query_history
                         ORDER BY executed_at_ms DESC, rowid DESC
                         LIMIT ?1",
                    )
                    .map_err(map_store_err)?;
                collect_raw_rows(&mut stmt, params![limit as i64])?
            }
            (Some(pid), None) => {
                let mut stmt = guard
                    .prepare(
                        "SELECT id, profile_id, engine, environment, redacted_sql,
                                status, elapsed_ms, row_count, executed_at_ms
                         FROM query_history
                         WHERE profile_id = ?1
                         ORDER BY executed_at_ms DESC, rowid DESC
                         LIMIT ?2",
                    )
                    .map_err(map_store_err)?;
                collect_raw_rows(&mut stmt, params![pid.to_string(), limit as i64])?
            }
            (None, Some(pattern)) => {
                let mut stmt = guard
                    .prepare(
                        "SELECT id, profile_id, engine, environment, redacted_sql,
                                status, elapsed_ms, row_count, executed_at_ms
                         FROM query_history
                         WHERE LOWER(redacted_sql) LIKE ?1 ESCAPE '\\'
                         ORDER BY executed_at_ms DESC, rowid DESC
                         LIMIT ?2",
                    )
                    .map_err(map_store_err)?;
                collect_raw_rows(&mut stmt, params![pattern, limit as i64])?
            }
            (Some(pid), Some(pattern)) => {
                let mut stmt = guard
                    .prepare(
                        "SELECT id, profile_id, engine, environment, redacted_sql,
                                status, elapsed_ms, row_count, executed_at_ms
                         FROM query_history
                         WHERE profile_id = ?1
                           AND LOWER(redacted_sql) LIKE ?2 ESCAPE '\\'
                         ORDER BY executed_at_ms DESC, rowid DESC
                         LIMIT ?3",
                    )
                    .map_err(map_store_err)?;
                collect_raw_rows(&mut stmt, params![pid.to_string(), pattern, limit as i64])?
            }
        };

        parse_raw_rows(rows)
    }

    pub fn clear(&self) -> CairnResult<()> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        guard
            .execute("DELETE FROM query_history", [])
            .map_err(map_store_err)?;
        Ok(())
    }

    /// Clear history entries belonging to a single profile and return the deleted count.
    pub fn clear_for_profile(&self, profile_id: Uuid) -> CairnResult<usize> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let deleted = guard
            .execute(
                "DELETE FROM query_history WHERE profile_id = ?1",
                params![profile_id.to_string()],
            )
            .map_err(map_store_err)?;
        Ok(deleted)
    }

    /// Explicitly prune history to at most `max_entries` most-recent rows.
    pub fn prune(&self, max_entries: usize) -> CairnResult<usize> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        prune_locked(&guard, max_entries)
    }
}

fn prune_locked(conn: &Connection, max_entries: usize) -> CairnResult<usize> {
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM query_history", [], |r| r.get(0))
        .map_err(map_store_err)?;
    if count <= max_entries as i64 {
        return Ok(0);
    }
    let deleted = conn
        .execute(
            "DELETE FROM query_history WHERE rowid IN (
                SELECT rowid FROM query_history
                ORDER BY executed_at_ms DESC, rowid DESC
                LIMIT -1 OFFSET ?1
             )",
            params![max_entries as i64],
        )
        .map_err(map_store_err)?;
    Ok(deleted)
}

fn build_like_pattern(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let mut escaped = String::with_capacity(lower.len() + 2);
    escaped.push('%');
    for ch in lower.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('%');
    escaped
}

fn collect_raw_rows<P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
) -> CairnResult<Vec<RawHistoryTuple>> {
    stmt.query_map(params, |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, Option<i64>>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })
    .map_err(map_store_err)?
    .collect::<Result<Vec<_>, _>>()
    .map_err(map_store_err)
}

fn parse_raw_rows(rows: Vec<RawHistoryTuple>) -> CairnResult<Vec<HistoryEntry>> {
    let mut entries = Vec::with_capacity(rows.len());
    for (id_s, pid_s, eng_s, env_s, sql, status, elapsed, row_count, ts) in rows {
        entries.push(HistoryEntry {
            id: Uuid::parse_str(&id_s)
                .map_err(|e| CairnError::storage(format!("invalid history id: {e}")))?,
            profile_id: Uuid::parse_str(&pid_s)
                .map_err(|e| CairnError::storage(format!("invalid profile id: {e}")))?,
            engine: serde_json::from_str(&eng_s)?,
            environment: serde_json::from_str(&env_s)?,
            redacted_sql: sql,
            status,
            elapsed_ms: u64::try_from(elapsed).unwrap_or(0),
            row_count: row_count.and_then(|r| u64::try_from(r).ok()),
            executed_at_ms: u64::try_from(ts).unwrap_or(0),
        });
    }
    Ok(entries)
}
