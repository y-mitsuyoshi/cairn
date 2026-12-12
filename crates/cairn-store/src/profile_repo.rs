//! Repository for non-secret connection profiles.

use std::sync::{Arc, Mutex};

use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, ConnectionConfig, EngineId, EnvironmentTag,
};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::map_store_err;

pub struct ProfileRepo {
    conn: Arc<Mutex<Connection>>,
}

impl ProfileRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    pub fn upsert(&self, cfg: &ConnectionConfig) -> CairnResult<()> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let engine_json = serde_json::to_string(&cfg.engine)?;
        let env_json = serde_json::to_string(&cfg.environment)?;
        let now = now_epoch_ms() as i64;

        guard
            .execute(
                "INSERT INTO connection_profiles (
                    profile_id, name, engine, environment, read_only,
                    host, port, database_name, username, file_path,
                    tls_enabled, ssh_enabled, extra_options_json, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(profile_id) DO UPDATE SET
                    name = excluded.name,
                    engine = excluded.engine,
                    environment = excluded.environment,
                    read_only = excluded.read_only,
                    host = excluded.host,
                    port = excluded.port,
                    database_name = excluded.database_name,
                    username = excluded.username,
                    file_path = excluded.file_path,
                    tls_enabled = excluded.tls_enabled,
                    ssh_enabled = excluded.ssh_enabled,
                    extra_options_json = excluded.extra_options_json,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    cfg.profile_id.to_string(),
                    cfg.name,
                    engine_json,
                    env_json,
                    i64::from(cfg.read_only),
                    cfg.host,
                    cfg.port.map(i64::from),
                    cfg.database,
                    cfg.username,
                    cfg.file_path,
                    i64::from(cfg.tls_enabled),
                    i64::from(cfg.ssh_enabled),
                    cfg.extra_options_json,
                    now,
                ],
            )
            .map_err(map_store_err)?;

        Ok(())
    }

    pub fn get(&self, profile_id: Uuid) -> CairnResult<Option<ConnectionConfig>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let row_opt = guard
            .query_row(
                "SELECT profile_id, name, engine, environment, read_only,
                        host, port, database_name, username, file_path,
                        tls_enabled, ssh_enabled, extra_options_json
                 FROM connection_profiles WHERE profile_id = ?1",
                params![profile_id.to_string()],
                row_to_raw_profile,
            )
            .optional()
            .map_err(map_store_err)?;

        row_opt.map(parse_raw_profile).transpose()
    }

    pub fn list(&self) -> CairnResult<Vec<ConnectionConfig>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let mut stmt = guard
            .prepare(
                "SELECT profile_id, name, engine, environment, read_only,
                        host, port, database_name, username, file_path,
                        tls_enabled, ssh_enabled, extra_options_json
                 FROM connection_profiles ORDER BY updated_at_ms DESC",
            )
            .map_err(map_store_err)?;

        let raw_rows = stmt
            .query_map([], row_to_raw_profile)
            .map_err(map_store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_store_err)?;

        raw_rows.into_iter().map(parse_raw_profile).collect()
    }

    pub fn delete(&self, profile_id: Uuid) -> CairnResult<bool> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let rows = guard
            .execute(
                "DELETE FROM connection_profiles WHERE profile_id = ?1",
                params![profile_id.to_string()],
            )
            .map_err(map_store_err)?;
        Ok(rows > 0)
    }
}

struct RawProfileRow {
    profile_id: String,
    name: String,
    engine: String,
    environment: String,
    read_only: i64,
    host: Option<String>,
    port: Option<i64>,
    database_name: Option<String>,
    username: Option<String>,
    file_path: Option<String>,
    tls_enabled: i64,
    ssh_enabled: i64,
    extra_options_json: Option<String>,
}

fn row_to_raw_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawProfileRow> {
    Ok(RawProfileRow {
        profile_id: row.get(0)?,
        name: row.get(1)?,
        engine: row.get(2)?,
        environment: row.get(3)?,
        read_only: row.get(4)?,
        host: row.get(5)?,
        port: row.get(6)?,
        database_name: row.get(7)?,
        username: row.get(8)?,
        file_path: row.get(9)?,
        tls_enabled: row.get(10)?,
        ssh_enabled: row.get(11)?,
        extra_options_json: row.get(12)?,
    })
}

fn parse_raw_profile(raw: RawProfileRow) -> CairnResult<ConnectionConfig> {
    let profile_id = Uuid::parse_str(&raw.profile_id)
        .map_err(|e| CairnError::storage(format!("invalid profile_id uuid: {e}")))?;
    let engine: EngineId = serde_json::from_str(&raw.engine)?;
    let environment: EnvironmentTag = serde_json::from_str(&raw.environment)?;
    let port = raw
        .port
        .map(|p| u16::try_from(p).map_err(|_| CairnError::storage("port out of range")))
        .transpose()?;

    Ok(ConnectionConfig {
        profile_id,
        name: raw.name,
        engine,
        environment,
        read_only: raw.read_only != 0,
        host: raw.host,
        port,
        database: raw.database_name,
        username: raw.username,
        file_path: raw.file_path,
        tls_enabled: raw.tls_enabled != 0,
        ssh_enabled: raw.ssh_enabled != 0,
        extra_options_json: raw.extra_options_json,
    })
}
