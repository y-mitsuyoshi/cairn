//! Local TTL-based relational schema cache for zero-latency SQL autocomplete.

use std::sync::{Arc, Mutex};

use cairn_core::{now_epoch_ms, CairnError, CairnResult, RelationalSchema};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::map_store_err;

pub const DEFAULT_SCHEMA_CACHE_TTL_SECS: u64 = 300;

pub struct SchemaCacheRepo {
    conn: Arc<Mutex<Connection>>,
}

impl SchemaCacheRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    pub fn put(
        &self,
        profile_id: Uuid,
        schema: &RelationalSchema,
        ttl_secs: u64,
    ) -> CairnResult<()> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let schema_json = serde_json::to_string(schema)?;
        let now = now_epoch_ms() as i64;

        guard
            .execute(
                "INSERT INTO schema_cache(profile_id, schema_json, cached_at_ms, ttl_secs)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(profile_id) DO UPDATE SET
                    schema_json = excluded.schema_json,
                    cached_at_ms = excluded.cached_at_ms,
                    ttl_secs = excluded.ttl_secs",
                params![profile_id.to_string(), schema_json, now, ttl_secs as i64],
            )
            .map_err(map_store_err)?;
        Ok(())
    }

    /// Retrieve cached schema if present and not expired relative to `now_ms`.
    pub fn get_fresh_at(
        &self,
        profile_id: Uuid,
        now_ms: u64,
    ) -> CairnResult<Option<RelationalSchema>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let row: Option<(String, i64, i64)> = guard
            .query_row(
                "SELECT schema_json, cached_at_ms, ttl_secs FROM schema_cache WHERE profile_id = ?1",
                params![profile_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_store_err)?;

        let Some((json, cached_at_ms, ttl_secs)) = row else {
            return Ok(None);
        };

        let cached_at = u64::try_from(cached_at_ms).unwrap_or(0);
        let ttl_ms = u64::try_from(ttl_secs).unwrap_or(0).saturating_mul(1_000);
        if now_ms.saturating_sub(cached_at) > ttl_ms {
            return Ok(None);
        }

        Ok(Some(serde_json::from_str(&json)?))
    }

    pub fn get_fresh(&self, profile_id: Uuid) -> CairnResult<Option<RelationalSchema>> {
        self.get_fresh_at(profile_id, now_epoch_ms())
    }

    pub fn invalidate(&self, profile_id: Uuid) -> CairnResult<()> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        guard
            .execute(
                "DELETE FROM schema_cache WHERE profile_id = ?1",
                params![profile_id.to_string()],
            )
            .map_err(map_store_err)?;
        Ok(())
    }
}
