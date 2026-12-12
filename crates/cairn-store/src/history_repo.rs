//! Repository for automatically redacted query execution history.

use std::sync::{Arc, Mutex};

use cairn_core::{now_epoch_ms, CairnError, CairnResult, EngineId, EnvironmentTag, Redactor};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::map_store_err;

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

pub struct HistoryRepo {
    conn: Arc<Mutex<Connection>>,
}

impl HistoryRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Persist a query execution entry after unconditionally applying `Redactor::redact`.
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
        let redacted_sql = Redactor::redact(raw_sql);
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
                    status,
                    elapsed_ms as i64,
                    row_count.map(|r| r as i64),
                    executed_at_ms as i64,
                ],
            )
            .map_err(map_store_err)?;

        Ok(HistoryEntry {
            id,
            profile_id,
            engine,
            environment,
            redacted_sql,
            status: status.to_string(),
            elapsed_ms,
            row_count,
            executed_at_ms,
        })
    }

    pub fn list_recent(&self, limit: usize) -> CairnResult<Vec<HistoryEntry>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let mut stmt = guard
            .prepare(
                "SELECT id, profile_id, engine, environment, redacted_sql,
                        status, elapsed_ms, row_count, executed_at_ms
                 FROM query_history
                 ORDER BY executed_at_ms DESC
                 LIMIT ?1",
            )
            .map_err(map_store_err)?;

        let rows = stmt
            .query_map(params![limit as i64], |row| {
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
            .map_err(map_store_err)?;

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
}
