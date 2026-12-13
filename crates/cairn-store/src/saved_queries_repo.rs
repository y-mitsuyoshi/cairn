//! Repository for saved SQL / Document / Key-Value query snippets with folder, tag,
//! profile, and search filtering.
//!
//! Security boundary: saved queries store only query templates and non-secret parameter
//! schemas — never raw credentials or secret parameter values.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use cairn_core::{now_epoch_ms, CairnError, CairnResult, EngineId, Paradigm, Redactor};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::map_store_err;

/// Maximum byte size of a saved query body (`query_text`, 256 KiB).
pub const MAX_SAVED_QUERY_TEXT_BYTES: usize = 256 * 1024;
const MAX_SAVED_QUERY_TITLE_BYTES: usize = 256;
const MAX_SAVED_QUERY_DESC_BYTES: usize = 4 * 1024;
const MAX_SAVED_QUERY_PARAMS_JSON_BYTES: usize = 64 * 1024;
const MAX_SAVED_QUERY_TAGS: usize = 32;
const MAX_SAVED_QUERIES_LIST_LIMIT: usize = 500;

fn default_paradigm() -> Paradigm {
    Paradigm::Relational
}

/// Persisted reusable query snippet stored in `cairn-store` (Migration v4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedQuery {
    #[serde(default = "Uuid::new_v4")]
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub engine: Option<EngineId>,
    #[serde(default)]
    pub profile_id: Option<Uuid>,
    #[serde(default = "default_paradigm")]
    pub paradigm: Paradigm,
    pub query_text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub params_schema_json: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

struct RawSavedQueryRow {
    id: String,
    title: String,
    description: Option<String>,
    folder: Option<String>,
    engine: Option<String>,
    profile_id: Option<String>,
    paradigm: String,
    query_text: String,
    tags_json: String,
    params_schema_json: Option<String>,
    pinned: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
}

pub struct SavedQueryRepo {
    conn: Arc<Mutex<Connection>>,
}

impl SavedQueryRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Create or update a saved query snippet and return the normalized persisted record.
    pub fn upsert(&self, query: &SavedQuery) -> CairnResult<SavedQuery> {
        let title = query.title.trim();
        if title.is_empty() {
            return Err(CairnError::invalid_input(
                "saved query title must not be empty",
            ));
        }
        if title.len() > MAX_SAVED_QUERY_TITLE_BYTES {
            return Err(CairnError::invalid_input(format!(
                "saved query title exceeds {MAX_SAVED_QUERY_TITLE_BYTES} bytes"
            )));
        }
        if query.query_text.trim().is_empty() {
            return Err(CairnError::invalid_input(
                "saved query text must not be empty",
            ));
        }
        if query.query_text.len() > MAX_SAVED_QUERY_TEXT_BYTES {
            return Err(CairnError::invalid_input(format!(
                "saved query text exceeds {} KiB safety limit",
                MAX_SAVED_QUERY_TEXT_BYTES / 1024
            )));
        }
        if query
            .description
            .as_deref()
            .is_some_and(|d| d.len() > MAX_SAVED_QUERY_DESC_BYTES)
        {
            return Err(CairnError::invalid_input(format!(
                "saved query description exceeds {MAX_SAVED_QUERY_DESC_BYTES} bytes"
            )));
        }
        if query
            .params_schema_json
            .as_deref()
            .is_some_and(|p| p.len() > MAX_SAVED_QUERY_PARAMS_JSON_BYTES)
        {
            return Err(CairnError::invalid_input(format!(
                "saved query params_schema_json exceeds {} KiB limit",
                MAX_SAVED_QUERY_PARAMS_JSON_BYTES / 1024
            )));
        }
        for (field, text) in [
            ("title", title),
            ("query_text", query.query_text.as_str()),
            ("description", query.description.as_deref().unwrap_or("")),
            (
                "params_schema_json",
                query.params_schema_json.as_deref().unwrap_or(""),
            ),
        ] {
            if Redactor::contains_uri_credentials(text) || Redactor::contains_pem_private_key(text)
            {
                return Err(CairnError::invalid_input(format!(
                    "saved query field `{field}` must not embed URI credentials or PEM private keys"
                )));
            }
        }

        let description = query
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let folder = query
            .folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut tags = normalize_tags(&query.tags);
        tags.truncate(MAX_SAVED_QUERY_TAGS);
        let tags_json = serde_json::to_string(&tags)?;
        let engine_json = query
            .engine
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let profile_id_str = query.profile_id.map(|id| id.to_string());
        let paradigm_str = paradigm_to_str(query.paradigm);

        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let now = now_epoch_ms();
        let existing_created_at: Option<i64> = guard
            .query_row(
                "SELECT created_at_ms FROM saved_queries WHERE id = ?1",
                params![query.id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_store_err)?;

        let fallback_created = if query.created_at_ms > 0 {
            query.created_at_ms
        } else {
            now
        };
        let created_at_ms = existing_created_at
            .and_then(|v| u64::try_from(v).ok())
            .filter(|&v| v > 0)
            .unwrap_or(fallback_created);
        let updated_at_ms = now;

        guard
            .execute(
                "INSERT INTO saved_queries (
                    id, title, description, folder, engine, profile_id, paradigm,
                    query_text, tags_json, params_schema_json, pinned,
                    created_at_ms, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    description = excluded.description,
                    folder = excluded.folder,
                    engine = excluded.engine,
                    profile_id = excluded.profile_id,
                    paradigm = excluded.paradigm,
                    query_text = excluded.query_text,
                    tags_json = excluded.tags_json,
                    params_schema_json = excluded.params_schema_json,
                    pinned = excluded.pinned,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    query.id.to_string(),
                    title,
                    description,
                    folder,
                    engine_json,
                    profile_id_str,
                    paradigm_str,
                    query.query_text,
                    tags_json,
                    query.params_schema_json,
                    i64::from(query.pinned),
                    created_at_ms as i64,
                    updated_at_ms as i64,
                ],
            )
            .map_err(map_store_err)?;

        Ok(SavedQuery {
            id: query.id,
            title: title.to_string(),
            description,
            folder,
            engine: query.engine,
            profile_id: query.profile_id,
            paradigm: query.paradigm,
            query_text: query.query_text.clone(),
            tags,
            params_schema_json: query.params_schema_json.clone(),
            pinned: query.pinned,
            created_at_ms,
            updated_at_ms,
        })
    }

    /// Retrieve a single saved query by ID.
    pub fn get(&self, id: Uuid) -> CairnResult<Option<SavedQuery>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let raw_opt = guard
            .query_row(
                "SELECT id, title, description, folder, engine, profile_id, paradigm,
                        query_text, tags_json, params_schema_json, pinned,
                        created_at_ms, updated_at_ms
                 FROM saved_queries
                 WHERE id = ?1",
                params![id.to_string()],
                row_to_raw_saved_query,
            )
            .optional()
            .map_err(map_store_err)?;

        raw_opt.map(parse_raw_saved_query).transpose()
    }

    /// List saved queries with optional folder, exact tag, profile, and substring search filters,
    /// ordered by pinned first then most recently updated.
    pub fn list_filtered(
        &self,
        folder: Option<&str>,
        tag: Option<&str>,
        profile_id: Option<Uuid>,
        search: Option<&str>,
        limit: usize,
    ) -> CairnResult<Vec<SavedQuery>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let mut where_clauses: Vec<String> = Vec::new();
        let mut bound: Vec<SqlValue> = Vec::new();
        let mut next_idx = 1usize;

        if let Some(folder_val) = folder.map(str::trim).filter(|s| !s.is_empty()) {
            where_clauses.push(format!("folder = ?{next_idx}"));
            bound.push(SqlValue::Text(folder_val.to_string()));
            next_idx += 1;
        }

        if let Some(pid) = profile_id {
            where_clauses.push(format!("profile_id = ?{next_idx}"));
            bound.push(SqlValue::Text(pid.to_string()));
            next_idx += 1;
        }

        if let Some(pattern) = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(build_like_pattern)
        {
            where_clauses.push(format!(
                "(LOWER(title) LIKE ?{next_idx} ESCAPE '\\' \
                  OR LOWER(COALESCE(description, '')) LIKE ?{next_idx} ESCAPE '\\' \
                  OR LOWER(query_text) LIKE ?{next_idx} ESCAPE '\\' \
                  OR LOWER(tags_json) LIKE ?{next_idx} ESCAPE '\\')"
            ));
            bound.push(SqlValue::Text(pattern));
            next_idx += 1;
        }

        let capped_limit = limit.min(MAX_SAVED_QUERIES_LIST_LIMIT);
        let tag_filter = tag.map(str::trim).filter(|s| !s.is_empty());
        if let Some(tag_needle) = tag_filter {
            where_clauses.push(format!(
                "EXISTS (SELECT 1 FROM json_each(saved_queries.tags_json) \
                 WHERE LOWER(json_each.value) = LOWER(?{next_idx}))"
            ));
            bound.push(SqlValue::Text(tag_needle.to_string()));
            next_idx += 1;
        }

        let mut sql = String::from(
            "SELECT id, title, description, folder, engine, profile_id, paradigm, \
                    query_text, tags_json, params_schema_json, pinned, \
                    created_at_ms, updated_at_ms \
             FROM saved_queries",
        );
        if !where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY pinned DESC, updated_at_ms DESC, rowid DESC");
        sql.push_str(&format!(" LIMIT ?{next_idx}"));
        bound.push(SqlValue::Integer(capped_limit as i64));

        let mut stmt = guard.prepare(&sql).map_err(map_store_err)?;
        let raw_rows = stmt
            .query_map(params_from_iter(bound), row_to_raw_saved_query)
            .map_err(map_store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_store_err)?;

        let mut results = Vec::with_capacity(raw_rows.len().min(capped_limit));
        for raw in raw_rows {
            let parsed = parse_raw_saved_query(raw)?;
            if let Some(tag_needle) = tag_filter {
                if !parsed
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(tag_needle))
                {
                    continue;
                }
            }
            results.push(parsed);
            if results.len() >= capped_limit {
                break;
            }
        }

        Ok(results)
    }

    /// List all distinct non-empty folder names sorted alphabetically.
    pub fn list_folders(&self) -> CairnResult<Vec<String>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let mut stmt = guard
            .prepare(
                "SELECT DISTINCT folder
                 FROM saved_queries
                 WHERE folder IS NOT NULL AND TRIM(folder) <> ''
                 ORDER BY LOWER(folder) ASC, folder ASC",
            )
            .map_err(map_store_err)?;

        let folders = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(map_store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_store_err)?;

        Ok(folders)
    }

    /// Delete a saved query by ID, returning `true` if a row was removed.
    pub fn delete(&self, id: Uuid) -> CairnResult<bool> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let removed = guard
            .execute(
                "DELETE FROM saved_queries WHERE id = ?1",
                params![id.to_string()],
            )
            .map_err(map_store_err)?;

        Ok(removed > 0)
    }
}

fn normalize_tags(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for tag in raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn paradigm_to_str(paradigm: Paradigm) -> &'static str {
    match paradigm {
        Paradigm::Relational => "relational",
        Paradigm::Document => "document",
        Paradigm::KeyValue => "key_value",
    }
}

fn parse_paradigm_str(raw: &str) -> CairnResult<Paradigm> {
    let cleaned = raw.trim().trim_matches('"');
    match cleaned {
        "relational" => Ok(Paradigm::Relational),
        "document" => Ok(Paradigm::Document),
        "key_value" => Ok(Paradigm::KeyValue),
        other => Err(CairnError::storage(format!(
            "invalid saved query paradigm `{other}`"
        ))),
    }
}

fn parse_engine_str(raw: &str) -> CairnResult<EngineId> {
    serde_json::from_str::<EngineId>(raw)
        .or_else(|_| serde_json::from_str::<EngineId>(&format!("\"{}\"", raw.trim())))
        .map_err(|e| CairnError::storage(format!("invalid saved query engine `{raw}`: {e}")))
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

fn row_to_raw_saved_query(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSavedQueryRow> {
    Ok(RawSavedQueryRow {
        id: row.get(0)?,
        title: row.get(1)?,
        description: row.get(2)?,
        folder: row.get(3)?,
        engine: row.get(4)?,
        profile_id: row.get(5)?,
        paradigm: row.get(6)?,
        query_text: row.get(7)?,
        tags_json: row.get(8)?,
        params_schema_json: row.get(9)?,
        pinned: row.get(10)?,
        created_at_ms: row.get(11)?,
        updated_at_ms: row.get(12)?,
    })
}

fn parse_raw_saved_query(raw: RawSavedQueryRow) -> CairnResult<SavedQuery> {
    let id = Uuid::parse_str(&raw.id)
        .map_err(|e| CairnError::storage(format!("invalid saved query id: {e}")))?;
    let engine = raw.engine.as_deref().map(parse_engine_str).transpose()?;
    let profile_id = raw
        .profile_id
        .as_deref()
        .map(|s| {
            Uuid::parse_str(s)
                .map_err(|e| CairnError::storage(format!("invalid saved query profile_id: {e}")))
        })
        .transpose()?;
    let paradigm = parse_paradigm_str(&raw.paradigm)?;
    let tags: Vec<String> = serde_json::from_str(&raw.tags_json)?;

    Ok(SavedQuery {
        id,
        title: raw.title,
        description: raw.description,
        folder: raw.folder,
        engine,
        profile_id,
        paradigm,
        query_text: raw.query_text,
        tags,
        params_schema_json: raw.params_schema_json,
        pinned: raw.pinned != 0,
        created_at_ms: u64::try_from(raw.created_at_ms).unwrap_or(0),
        updated_at_ms: u64::try_from(raw.updated_at_ms).unwrap_or(0),
    })
}
