//! Pure-Rust Apache CouchDB REST/Mango protocol parsers and builders.

use serde_json::{Map, Value};

use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, CollectionMeta, DocumentQuerySpec, EngineId, Redactor,
    ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry,
};

/// Default CouchDB Mango `_find` / `_all_docs` page size.
pub const DEFAULT_COUCHDB_PAGE_SIZE: u64 = 250;

/// Validate a CouchDB database name against path traversal and control characters.
pub fn validate_couchdb_db_name(db: &str) -> CairnResult<&str> {
    let trimmed = db.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "CouchDB database name cannot be empty",
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(CairnError::invalid_input(
            "CouchDB database name cannot contain `..`",
        ));
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(CairnError::invalid_input(
            "CouchDB database name contains whitespace or control characters",
        ));
    }
    Ok(trimmed)
}

/// Validate a CouchDB document `_id` against control bytes and empty values.
pub fn validate_couchdb_doc_id(doc_id: &str) -> CairnResult<&str> {
    let trimmed = doc_id.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "CouchDB document `_id` cannot be empty",
        ));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CairnError::invalid_input(
            "CouchDB document `_id` contains control characters",
        ));
    }
    Ok(trimmed)
}

/// Parse `POST /_dbs_info` response into `CollectionMeta` entries.
pub fn parse_couchdb_dbs_info(body: &Value) -> CairnResult<Vec<CollectionMeta>> {
    let Some(arr) = body.as_array() else {
        return Err(CairnError::protocol(
            "CouchDB /_dbs_info did not return a JSON array",
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(name) = entry.get("key").and_then(Value::as_str) else {
            continue;
        };
        let doc_count = entry
            .get("info")
            .and_then(|i| i.get("doc_count"))
            .and_then(Value::as_u64);
        out.push(CollectionMeta {
            database: name.to_string(),
            name: name.to_string(),
            estimated_document_count: doc_count,
        });
    }
    out.sort_by(|a, b| {
        let a_sys = a.name.starts_with('_');
        let b_sys = b.name.starts_with('_');
        a_sys.cmp(&b_sys).then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// Returns `true` when `filter_json` represents an empty filter (should use `_all_docs`).
pub fn is_empty_couchdb_filter(filter_json: &str) -> bool {
    let t = filter_json.trim();
    t.is_empty() || t == "{}"
}

/// Build a CouchDB Mango `POST /{db}/_find` request body from `DocumentQuerySpec` and optional bookmark.
pub fn build_couchdb_mango_body(
    spec: &DocumentQuerySpec,
    page_limit: u64,
    bookmark: Option<&str>,
) -> CairnResult<Value> {
    let trimmed = spec.filter_json.trim();
    let mut body = if trimmed.is_empty() || trimmed == "{}" {
        let mut m = Map::new();
        m.insert("selector".to_string(), Value::Object(Map::new()));
        m
    } else {
        let parsed: Value = serde_json::from_str(trimmed)
            .map_err(|e| CairnError::invalid_input(format!("invalid Mango selector JSON: {e}")))?;
        let Value::Object(obj) = parsed else {
            return Err(CairnError::invalid_input(
                "CouchDB Mango query filter must be a JSON object",
            ));
        };
        if obj.contains_key("selector") {
            obj
        } else {
            let mut m = Map::new();
            m.insert("selector".to_string(), Value::Object(obj));
            m
        }
    };

    body.insert("limit".to_string(), Value::Number(page_limit.max(1).into()));
    if let Some(bm) = bookmark.filter(|s| !s.is_empty()) {
        body.insert("bookmark".to_string(), Value::String(bm.to_string()));
    }

    if let Some(proj_raw) = spec
        .projection_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "{}")
    {
        if !body.contains_key("fields") {
            let parsed: Value = serde_json::from_str(proj_raw)
                .map_err(|e| CairnError::invalid_input(format!("invalid projection JSON: {e}")))?;
            match parsed {
                Value::Array(arr) => {
                    body.insert("fields".to_string(), Value::Array(arr));
                }
                Value::Object(map) => {
                    let fields: Vec<Value> = map
                        .into_iter()
                        .filter(|(_, v)| match v {
                            Value::Bool(b) => *b,
                            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                            _ => true,
                        })
                        .map(|(k, _)| Value::String(k))
                        .collect();
                    if !fields.is_empty() {
                        body.insert("fields".to_string(), Value::Array(fields));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(sort_raw) = spec
        .sort_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "{}" && *s != "[]")
    {
        if !body.contains_key("sort") {
            let parsed: Value = serde_json::from_str(sort_raw)
                .map_err(|e| CairnError::invalid_input(format!("invalid sort JSON: {e}")))?;
            match parsed {
                Value::Array(arr) => {
                    body.insert("sort".to_string(), Value::Array(arr));
                }
                Value::Object(map) => {
                    let sort_entries: Vec<Value> = map
                        .into_iter()
                        .map(|(field, dir)| {
                            let ord = match dir {
                                Value::Number(n) if n.as_i64() == Some(-1) => "desc",
                                Value::String(ref s) if s.eq_ignore_ascii_case("desc") => "desc",
                                _ => "asc",
                            };
                            let mut entry = Map::new();
                            entry.insert(field, Value::String(ord.to_string()));
                            Value::Object(entry)
                        })
                        .collect();
                    if !sort_entries.is_empty() {
                        body.insert("sort".to_string(), Value::Array(sort_entries));
                    }
                }
                _ => {}
            }
        }
    }

    Ok(Value::Object(body))
}

/// Extract `_id` (required) and optional `_rev` from a CouchDB filter JSON object.
pub fn extract_couchdb_id_and_rev(filter_json: &str) -> CairnResult<(String, Option<String>)> {
    let parsed: Value = serde_json::from_str(filter_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid CouchDB filter JSON: {e}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(CairnError::invalid_input(
            "CouchDB filter must be a JSON object with `_id`",
        ));
    };
    let raw_id = obj
        .get("_id")
        .or_else(|| obj.get("id"))
        .ok_or_else(|| CairnError::invalid_input("CouchDB filter must specify `_id`"))?;
    let id = match raw_id {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => {
            return Err(CairnError::invalid_input(
                "CouchDB `_id` must be a string or number",
            ));
        }
    };
    validate_couchdb_doc_id(&id)?;

    let rev = obj
        .get("_rev")
        .or_else(|| obj.get("rev"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Ok((id, rev))
}

/// Strip weak-ETag prefix (`W/`) and surrounding quotes from a CouchDB `ETag` header to obtain `_rev`.
pub fn parse_couchdb_etag_rev(etag: &str) -> Option<String> {
    let stripped = etag
        .trim()
        .strip_prefix("W/")
        .unwrap_or(etag.trim())
        .trim_matches('"')
        .trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// Parse `GET /_active_tasks` JSON array into `ServerProcessEntry` rows.
pub fn parse_couchdb_active_tasks(body: &Value) -> Vec<ServerProcessEntry> {
    let Some(arr) = body.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, task) in arr.iter().enumerate() {
        let id = task
            .get("pid")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("task-{}", idx + 1));
        let user = task.get("user").and_then(Value::as_str).map(str::to_string);
        let node = task.get("node").and_then(Value::as_str).map(str::to_string);
        let db = task
            .get("database")
            .and_then(Value::as_str)
            .map(str::to_string);
        let cmd = task.get("type").and_then(Value::as_str).map(str::to_string);
        let progress = task.get("progress").and_then(Value::as_u64);
        let state = progress.map(|p| format!("{p}%"));
        let duration_ms = match (
            task.get("started_on").and_then(Value::as_u64),
            task.get("updated_on").and_then(Value::as_u64),
        ) {
            (Some(start), Some(upd)) if upd >= start => Some((upd - start).saturating_mul(1_000)),
            _ => None,
        };
        let info = task
            .get("source")
            .and_then(Value::as_str)
            .or_else(|| task.get("design_document").and_then(Value::as_str))
            .map(Redactor::redact);

        out.push(ServerProcessEntry {
            id,
            user,
            host: node,
            database: db,
            command: cmd,
            state,
            duration_ms,
            info,
        });
    }
    out
}

/// Build `ServerMetricsSnapshot` from CouchDB `GET /` version and `GET /_node/_local/_stats`.
pub fn build_couchdb_metrics_snapshot(
    version: &str,
    stats: &Value,
    db_count: Option<usize>,
) -> ServerMetricsSnapshot {
    let mut metrics = Vec::new();
    let read_val = |ptr: &str| {
        stats
            .pointer(ptr)
            .and_then(|v| v.get("value").or(Some(v)))
            .and_then(Value::as_u64)
    };

    let db_reads = read_val("/couchdb/database_reads").unwrap_or(0);
    let db_writes = read_val("/couchdb/database_writes").unwrap_or(0);
    let open_dbs = read_val("/couchdb/open_databases").unwrap_or(0);
    let open_os_files = read_val("/couchdb/open_os_files").unwrap_or(0);
    let httpd_requests = read_val("/couchdb/httpd/requests").unwrap_or(0);
    let status_200 = read_val("/couchdb/httpd_status_codes/200").unwrap_or(0);
    let status_500 = read_val("/couchdb/httpd_status_codes/500").unwrap_or(0);

    metrics.push(ServerMetricItem {
        key: "version".to_string(),
        label: "Server Version".to_string(),
        value: version.to_string(),
        unit: None,
        category: "Server".to_string(),
    });
    if let Some(cnt) = db_count {
        metrics.push(ServerMetricItem {
            key: "database_count".to_string(),
            label: "Databases".to_string(),
            value: cnt.to_string(),
            unit: None,
            category: "Storage".to_string(),
        });
    }
    metrics.push(ServerMetricItem {
        key: "open_databases".to_string(),
        label: "Open Databases".to_string(),
        value: open_dbs.to_string(),
        unit: None,
        category: "Storage".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "open_os_files".to_string(),
        label: "Open OS Files".to_string(),
        value: open_os_files.to_string(),
        unit: None,
        category: "Storage".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "database_reads".to_string(),
        label: "Document Reads".to_string(),
        value: db_reads.to_string(),
        unit: None,
        category: "Throughput".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "database_writes".to_string(),
        label: "Document Writes".to_string(),
        value: db_writes.to_string(),
        unit: None,
        category: "Throughput".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "httpd_requests".to_string(),
        label: "HTTP Requests".to_string(),
        value: httpd_requests.to_string(),
        unit: None,
        category: "HTTP".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "http_200".to_string(),
        label: "HTTP 200 Responses".to_string(),
        value: status_200.to_string(),
        unit: None,
        category: "HTTP".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "http_500".to_string(),
        label: "HTTP 500 Errors".to_string(),
        value: status_500.to_string(),
        unit: None,
        category: "HTTP".to_string(),
    });

    if let Some(mean_ms) = stats
        .pointer("/couchdb/request_time/value/arithmetic_mean")
        .and_then(Value::as_f64)
    {
        metrics.push(ServerMetricItem {
            key: "request_time_mean_ms".to_string(),
            label: "Mean Request Latency".to_string(),
            value: format!("{mean_ms:.2}"),
            unit: Some("ms".to_string()),
            category: "Latency".to_string(),
        });
    }

    let summary = format!(
        "Apache CouchDB {version} • {open_dbs} open dbs • {db_reads} reads • {db_writes} writes"
    );

    ServerMetricsSnapshot {
        engine: EngineId::CouchDb,
        summary,
        metrics,
        collected_at_ms: now_epoch_ms(),
    }
}
