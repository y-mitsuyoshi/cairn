//! Pure-Rust Elasticsearch / OpenSearch JSON DSL, `_cat/indices`, `_bulk`, `_tasks`, and
//! cluster/node metrics protocol helpers.

use serde_json::{Map, Value};

use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, CollectionMeta, DocumentQuerySpec, EngineId, Redactor,
    ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry,
};

/// Maximum single `_search` page size.
pub const MAX_ES_SEARCH_SIZE: u64 = 10_000;

/// Elasticsearch default `index.max_result_window` (`from + size` upper bound).
pub const MAX_ES_RESULT_WINDOW: u64 = 10_000;

/// Elasticsearch index name length limit (bytes).
const MAX_ES_INDEX_NAME_BYTES: usize = 255;

/// Elasticsearch document `_id` length limit (bytes).
const MAX_ES_DOC_ID_BYTES: usize = 512;

/// Default `_search` page size when caller omits `limit`.
pub const DEFAULT_ES_SEARCH_SIZE: u64 = 100;

/// Parsed cluster banner returned by `GET /`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EsClusterInfo {
    pub distribution: String,
    pub version: String,
    pub cluster_name: String,
    pub node_name: String,
}

/// Validate an Elasticsearch/OpenSearch index name against path traversal and CRLF injection.
///
/// The RAW input is validated (never trimmed first) and rejects: empty names, `.` / `..`,
/// any `..` sequence, a leading `_` / `-` / `+` (reserved endpoints such as `_all` / `_search`),
/// wildcard / multi-target syntax (`*`, `,`), path / query delimiters, quotes, and control bytes.
pub fn validate_es_index(index: &str) -> CairnResult<&str> {
    if index.is_empty() {
        return Err(CairnError::invalid_input(
            "Elasticsearch index name cannot be empty",
        ));
    }
    if index == "." || index == ".." || index.contains("..") {
        return Err(CairnError::invalid_input(
            "Elasticsearch index name cannot be `.`/`..` or contain `..`",
        ));
    }
    if index.starts_with(['_', '-', '+']) {
        return Err(CairnError::invalid_input(
            "Elasticsearch index name cannot start with `_`, `-`, or `+`",
        ));
    }
    if index.len() > MAX_ES_INDEX_NAME_BYTES {
        return Err(CairnError::invalid_input(format!(
            "Elasticsearch index name exceeds {MAX_ES_INDEX_NAME_BYTES} bytes"
        )));
    }
    let forbidden = |b: u8| {
        b <= 0x20
            || b == 0x7f
            || matches!(
                b,
                b'/' | b'\\' | b'?' | b'#' | b'*' | b',' | b'"' | b'<' | b'>' | b'|' | b':'
            )
    };
    if index.bytes().any(forbidden) {
        return Err(CairnError::invalid_input(
            "Elasticsearch index name contains forbidden wildcard, path, or control characters",
        ));
    }
    Ok(index)
}

/// Validate an Elasticsearch/OpenSearch document `_id` (RAW input, never trimmed first) against
/// control bytes, `.`/`..`, and `../` / `..\` traversal sequences.
pub fn validate_es_doc_id(doc_id: &str) -> CairnResult<&str> {
    if doc_id.is_empty() {
        return Err(CairnError::invalid_input(
            "Elasticsearch document `_id` cannot be empty",
        ));
    }
    if doc_id.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CairnError::invalid_input(
            "Elasticsearch document `_id` contains control characters",
        ));
    }
    if doc_id.trim().len() != doc_id.len() {
        return Err(CairnError::invalid_input(
            "Elasticsearch document `_id` cannot have leading or trailing whitespace",
        ));
    }
    if doc_id == "."
        || doc_id == ".."
        || doc_id.contains("../")
        || doc_id.contains("..\\")
        || doc_id.ends_with("/..")
    {
        return Err(CairnError::invalid_input(
            "Elasticsearch document `_id` cannot be `.`/`..` or contain `../` traversal",
        ));
    }
    if doc_id.len() > MAX_ES_DOC_ID_BYTES {
        return Err(CairnError::invalid_input(format!(
            "Elasticsearch document `_id` exceeds {MAX_ES_DOC_ID_BYTES} bytes"
        )));
    }
    Ok(doc_id)
}

/// Validate an Elasticsearch/OpenSearch task id (`<node_id>:<task_number>`).
pub fn validate_es_task_id(task_id: &str) -> CairnResult<&str> {
    let valid = task_id.split_once(':').is_some_and(|(node, num)| {
        !node.is_empty()
            && node
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
    });
    if !valid {
        return Err(CairnError::invalid_input(
            "Elasticsearch task id must look like `<node_id>:<task_number>`",
        ));
    }
    Ok(task_id)
}

/// Auto-detect Elasticsearch vs OpenSearch and extract version metadata from `GET /`.
pub fn parse_es_root_info(root: &Value) -> EsClusterInfo {
    let cluster_name = root
        .get("cluster_name")
        .and_then(Value::as_str)
        .unwrap_or("elasticsearch")
        .to_string();
    let node_name = root
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("node")
        .to_string();
    let version_obj = root.get("version").and_then(Value::as_object);
    let version = version_obj
        .and_then(|v| v.get("number"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let dist_raw = version_obj
        .and_then(|v| v.get("distribution"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let tagline = root.get("tagline").and_then(Value::as_str).unwrap_or("");
    let distribution = if dist_raw.eq_ignore_ascii_case("opensearch")
        || tagline.to_ascii_lowercase().contains("opensearch")
    {
        "OpenSearch".to_string()
    } else {
        "Elasticsearch".to_string()
    };

    EsClusterInfo {
        distribution,
        version,
        cluster_name,
        node_name,
    }
}

/// Parse `/_cat/indices?format=json` into sorted `CollectionMeta` entries (user indices first).
pub fn parse_cat_indices(body: &Value, cluster_name: &str) -> CairnResult<Vec<CollectionMeta>> {
    let Some(arr) = body.as_array() else {
        return Err(CairnError::protocol(
            "Elasticsearch /_cat/indices did not return a JSON array",
        ));
    };

    let mut cols = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(name) = entry.get("index").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let doc_count = match entry.get("docs.count") {
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::String(s)) => s.trim().parse::<u64>().ok(),
            _ => None,
        };
        cols.push(CollectionMeta {
            database: cluster_name.to_string(),
            name: name.to_string(),
            estimated_document_count: doc_count,
        });
    }

    cols.sort_by(|a, b| {
        let a_sys = a.name.starts_with('.');
        let b_sys = b.name.starts_with('.');
        a_sys.cmp(&b_sys).then_with(|| a.name.cmp(&b.name))
    });
    Ok(cols)
}

const ES_SEARCH_TOP_KEYS: &[&str] = &[
    "query",
    "aggs",
    "aggregations",
    "from",
    "size",
    "sort",
    "_source",
    "search_after",
    "highlight",
    "post_filter",
    "track_total_hits",
    "min_score",
    "timeout",
    "collapse",
    "fields",
    "docvalue_fields",
    "stored_fields",
    "runtime_mappings",
    "suggest",
    "knn",
    "terminate_after",
];

/// Returns `true` when `value` has the JSON type Elasticsearch expects for top-level search key
/// `key` (so plain field filters like `{"size": "large"}` are NOT mistaken for Query DSL).
fn is_valid_dsl_value(key: &str, value: &Value) -> bool {
    match key {
        "query" | "aggs" | "aggregations" | "highlight" | "post_filter" | "collapse"
        | "runtime_mappings" | "suggest" => value.is_object(),
        "from" | "size" | "terminate_after" => value.as_u64().is_some(),
        "min_score" => value.is_number(),
        "search_after" | "docvalue_fields" => value.is_array(),
        "track_total_hits" => value.is_boolean() || value.as_u64().is_some(),
        "timeout" => value.is_string(),
        "sort" | "knn" => value.is_array() || value.is_object() || value.is_string(),
        "_source" | "fields" | "stored_fields" => {
            value.is_boolean() || value.is_array() || value.is_object() || value.is_string()
        }
        _ => false,
    }
}

/// Returns `true` only when EVERY key is a known top-level search key with a valid JSON type.
fn looks_like_search_dsl(obj: &Map<String, Value>) -> bool {
    !obj.is_empty()
        && obj
            .iter()
            .all(|(k, v)| ES_SEARCH_TOP_KEYS.contains(&k.as_str()) && is_valid_dsl_value(k, v))
}

/// Returns `true` only when the object is a single Query DSL clause (`{"match": {...}}`).
fn looks_like_query_clause(obj: &Map<String, Value>) -> bool {
    obj.len() == 1
        && obj
            .iter()
            .all(|(k, v)| ES_QUERY_CLAUSE_KEYS.contains(&k.as_str()) && v.is_object())
}

/// Clamp user-supplied raw DSL `size` / `from` against `MAX_ES_SEARCH_SIZE`, the caller's limit,
/// and the `from + size <= MAX_ES_RESULT_WINDOW` window.
fn clamp_dsl_pagination(body: &mut Map<String, Value>, limit: Option<u64>) -> CairnResult<()> {
    let from = match body.get("from") {
        None => 0,
        Some(v) => v.as_u64().ok_or_else(|| {
            CairnError::invalid_input("Elasticsearch `from` must be a non-negative integer")
        })?,
    };
    if from >= MAX_ES_RESULT_WINDOW {
        return Err(CairnError::invalid_input(format!(
            "Elasticsearch `from` must be < {MAX_ES_RESULT_WINDOW} (use search_after for deep paging)"
        )));
    }
    let requested = match body.get("size") {
        None => limit.unwrap_or(DEFAULT_ES_SEARCH_SIZE),
        Some(v) => v.as_u64().ok_or_else(|| {
            CairnError::invalid_input("Elasticsearch `size` must be a non-negative integer")
        })?,
    };
    let mut size = requested.min(MAX_ES_SEARCH_SIZE);
    if let Some(lim) = limit {
        size = size.min(lim);
    }
    size = size.min(MAX_ES_RESULT_WINDOW - from);
    body.insert("size".to_string(), Value::Number(size.into()));
    Ok(())
}

const ES_QUERY_CLAUSE_KEYS: &[&str] = &[
    "match",
    "match_all",
    "match_phrase",
    "multi_match",
    "term",
    "terms",
    "bool",
    "range",
    "exists",
    "prefix",
    "wildcard",
    "regexp",
    "query_string",
    "simple_query_string",
    "ids",
    "nested",
];

/// Prepared pagination plan for Elasticsearch/OpenSearch `_search` execution.
#[derive(Debug, Clone, PartialEq)]
pub struct EsSearchPlan {
    pub body: Map<String, Value>,
    pub target_limit: Option<u64>,
    pub initial_from: u64,
    pub explicit_search_after: bool,
}

fn parse_es_base_search_body(spec: &DocumentQuerySpec) -> CairnResult<Map<String, Value>> {
    let trimmed = spec.filter_json.trim();
    let mut body = if trimmed.is_empty() || trimmed == "{}" {
        let mut m = Map::new();
        m.insert("query".to_string(), serde_json::json!({ "match_all": {} }));
        m
    } else {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
            CairnError::invalid_input(format!("invalid Elasticsearch query JSON: {e}"))
        })?;
        let Value::Object(obj) = parsed else {
            return Err(CairnError::invalid_input(
                "Elasticsearch filter/query must be a JSON object",
            ));
        };

        if looks_like_search_dsl(&obj) {
            obj
        } else if looks_like_query_clause(&obj) {
            let mut m = Map::new();
            m.insert("query".to_string(), Value::Object(obj));
            m
        } else {
            // Plain field-equality filter `{"status": "ok"}` -> `bool.filter` term clauses.
            let filters: Vec<Value> = obj
                .into_iter()
                .map(|(field, val)| {
                    let mut term_inner = Map::new();
                    term_inner.insert(field, val);
                    let mut clause = Map::new();
                    clause.insert("term".to_string(), Value::Object(term_inner));
                    Value::Object(clause)
                })
                .collect();
            let mut m = Map::new();
            m.insert(
                "query".to_string(),
                serde_json::json!({ "bool": { "filter": filters } }),
            );
            m
        }
    };

    if let Some(proj_raw) = spec
        .projection_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "{}")
    {
        if !body.contains_key("_source") {
            let parsed: Value = serde_json::from_str(proj_raw)
                .map_err(|e| CairnError::invalid_input(format!("invalid projection JSON: {e}")))?;
            match parsed {
                Value::Array(fields) => {
                    body.insert("_source".to_string(), Value::Array(fields));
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
                        body.insert("_source".to_string(), Value::Array(fields));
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
                    let clauses: Vec<Value> = map
                        .into_iter()
                        .map(|(field, dir)| {
                            let order = match dir {
                                Value::Number(n) if n.as_i64() == Some(-1) => "desc",
                                Value::String(ref s) if s.eq_ignore_ascii_case("desc") => "desc",
                                _ => "asc",
                            };
                            let mut spec_obj = Map::new();
                            spec_obj.insert("order".to_string(), Value::String(order.to_string()));
                            let mut entry = Map::new();
                            entry.insert(field, Value::Object(spec_obj));
                            Value::Object(entry)
                        })
                        .collect();
                    if !clauses.is_empty() {
                        body.insert("sort".to_string(), Value::Array(clauses));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(max_ms) = spec.max_time_ms.filter(|&ms| ms > 0) {
        if !body.contains_key("timeout") {
            body.insert("timeout".to_string(), Value::String(format!("{max_ms}ms")));
        }
    }

    Ok(body)
}

fn sort_clause_has_tiebreaker(clause: &Value) -> bool {
    match clause {
        Value::String(s) => matches!(s.as_str(), "_doc" | "_shard_doc" | "_id"),
        Value::Object(map) => {
            map.contains_key("_doc") || map.contains_key("_shard_doc") || map.contains_key("_id")
        }
        _ => false,
    }
}

/// Ensure an Elasticsearch `_search` body carries a deterministic sort order with a `_doc`
/// tie-breaker so `search_after` continuation paging works reliably past 100 and 10,000 docs.
pub fn ensure_es_deterministic_sort(body: &mut Map<String, Value>) {
    match body.get("sort").cloned() {
        None => {
            body.insert(
                "sort".to_string(),
                serde_json::json!([{ "_score": "desc" }, { "_doc": "asc" }]),
            );
        }
        Some(Value::Array(mut arr)) => {
            if !arr.iter().any(sort_clause_has_tiebreaker) {
                arr.push(serde_json::json!({ "_doc": "asc" }));
            }
            body.insert("sort".to_string(), Value::Array(arr));
        }
        Some(single) => {
            let mut arr = vec![single];
            if !arr.iter().any(sort_clause_has_tiebreaker) {
                arr.push(serde_json::json!({ "_doc": "asc" }));
            }
            body.insert("sort".to_string(), Value::Array(arr));
        }
    }
}

/// Build an Elasticsearch/OpenSearch `/_search` JSON body from `DocumentQuerySpec`.
pub fn build_es_search_body(spec: &DocumentQuerySpec) -> CairnResult<Value> {
    let mut body = parse_es_base_search_body(spec)?;
    clamp_dsl_pagination(&mut body, spec.limit)?;
    Ok(Value::Object(body))
}

/// Build a paginated `_search` execution plan from `DocumentQuerySpec`.
///
/// Unlike single-page `build_es_search_body`, this distinguishes an omitted `limit` (`None`)
/// from an explicit raw DSL `size`, enabling multi-page `search_after` / `from` continuation
/// so `limit: None` never silently truncates at 100 documents.
pub fn build_es_paginated_search_plan(spec: &DocumentQuerySpec) -> CairnResult<EsSearchPlan> {
    let mut body = parse_es_base_search_body(spec)?;

    let initial_from = match body.get("from") {
        None => 0,
        Some(v) => v.as_u64().ok_or_else(|| {
            CairnError::invalid_input("Elasticsearch `from` must be a non-negative integer")
        })?,
    };
    if initial_from >= MAX_ES_RESULT_WINDOW {
        return Err(CairnError::invalid_input(format!(
            "Elasticsearch `from` must be < {MAX_ES_RESULT_WINDOW} (use search_after for deep paging)"
        )));
    }

    let dsl_size = match body.get("size") {
        None => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            CairnError::invalid_input("Elasticsearch `size` must be a non-negative integer")
        })?),
    };

    let explicit_search_after = body.contains_key("search_after");
    let target_limit = match (spec.limit, dsl_size) {
        (Some(lim), Some(ds)) => Some(lim.min(ds)),
        (Some(lim), None) => Some(lim),
        (None, Some(ds)) => Some(ds),
        (None, None) => None,
    };

    let raw_first_size = match target_limit {
        Some(0) => 0,
        Some(lim) => lim.min(MAX_ES_SEARCH_SIZE),
        None => DEFAULT_ES_SEARCH_SIZE,
    };
    let first_page_size = raw_first_size.min(MAX_ES_RESULT_WINDOW - initial_from);
    body.insert("size".to_string(), Value::Number(first_page_size.into()));

    let may_paginate =
        !explicit_search_after && target_limit.is_none_or(|lim| lim > first_page_size);
    if may_paginate {
        ensure_es_deterministic_sort(&mut body);
    }

    Ok(EsSearchPlan {
        body,
        target_limit,
        initial_from,
        explicit_search_after,
    })
}

/// Extract the `sort` cursor array of the last hit in an Elasticsearch `_search` response
/// for `search_after` continuation paging.
pub fn extract_es_last_hit_sort(response: &Value) -> Option<Vec<Value>> {
    response
        .get("hits")
        .and_then(|h| h.get("hits"))
        .and_then(Value::as_array)
        .and_then(|hits| hits.last())
        .and_then(|hit| hit.get("sort"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .cloned()
}

/// Extract the exact total hit count from an Elasticsearch `_search` response when reported
/// with `"relation": "eq"` (ES 7+/8+/OpenSearch) or as a legacy integer `hits.total`.
pub fn extract_es_exact_total_hits(response: &Value) -> Option<u64> {
    let total = response.get("hits")?.get("total")?;
    if let Some(n) = total.as_u64() {
        return Some(n);
    }
    let obj = total.as_object()?;
    if obj.get("relation").and_then(Value::as_str) == Some("eq") {
        obj.get("value").and_then(Value::as_u64)
    } else {
        None
    }
}

/// Build an Elasticsearch/OpenSearch aggregation search body (`size: 0, aggs: ...`).
pub fn build_es_aggregate_body(
    pipeline_json: &str,
    max_time_ms: Option<u64>,
) -> CairnResult<Value> {
    let trimmed = pipeline_json.trim();
    if trimmed.is_empty() || trimmed == "{}" || trimmed == "[]" {
        return Err(CairnError::invalid_input(
            "Elasticsearch aggregation definition cannot be empty",
        ));
    }
    let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
        CairnError::invalid_input(format!("invalid Elasticsearch aggregation JSON: {e}"))
    })?;

    let mut body = match parsed {
        Value::Object(obj) => {
            if obj.contains_key("aggs") || obj.contains_key("aggregations") {
                obj
            } else {
                let mut m = Map::new();
                m.insert("size".to_string(), Value::Number(0.into()));
                m.insert("aggs".to_string(), Value::Object(obj));
                m
            }
        }
        Value::Array(mut arr) => {
            if arr.len() == 1 {
                if let Some(Value::Object(obj)) = arr.pop() {
                    if obj.contains_key("aggs") || obj.contains_key("aggregations") {
                        obj
                    } else {
                        let mut m = Map::new();
                        m.insert("size".to_string(), Value::Number(0.into()));
                        m.insert("aggs".to_string(), Value::Object(obj));
                        m
                    }
                } else {
                    return Err(CairnError::invalid_input(
                        "Elasticsearch aggregation JSON must be an object or single-element array",
                    ));
                }
            } else {
                return Err(CairnError::invalid_input(
                    "Elasticsearch aggregation JSON must be an object containing `aggs` definitions",
                ));
            }
        }
        _ => {
            return Err(CairnError::invalid_input(
                "Elasticsearch aggregation JSON must be a JSON object",
            ));
        }
    };

    body.entry("size".to_string())
        .or_insert_with(|| Value::Number(0.into()));
    if let Some(max_ms) = max_time_ms.filter(|&ms| ms > 0) {
        body.entry("timeout".to_string())
            .or_insert_with(|| Value::String(format!("{max_ms}ms")));
    }

    Ok(Value::Object(body))
}

/// Extract flattened document JSON objects from an Elasticsearch `_search` response,
/// preserving `_id`, `_index`, and `_score` alongside `_source` fields.
pub fn extract_es_search_hits(response: &Value) -> Vec<Value> {
    let Some(hits) = response
        .get("hits")
        .and_then(|h| h.get("hits"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut docs = Vec::with_capacity(hits.len());
    for hit in hits {
        let mut out = Map::new();
        if let Some(id) = hit.get("_id") {
            out.insert("_id".to_string(), id.clone());
        }
        if let Some(idx) = hit.get("_index") {
            out.insert("_index".to_string(), idx.clone());
        }
        if let Some(score) = hit.get("_score").filter(|s| !s.is_null()) {
            out.insert("_score".to_string(), score.clone());
        }
        if let Some(Value::Object(src)) = hit.get("_source") {
            for (k, v) in src {
                out.insert(k.clone(), v.clone());
            }
        }
        docs.push(Value::Object(out));
    }
    docs
}

/// Extract document `_id` from a replace/delete filter JSON (`{"_id": "..."}` or `{"id": "..."}`).
pub fn extract_es_doc_id_from_filter(filter_json: &str) -> CairnResult<String> {
    let parsed: Value = serde_json::from_str(filter_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid filter JSON: {e}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(CairnError::invalid_input(
            "Elasticsearch document filter must be a JSON object with `_id`",
        ));
    };
    let raw_id = obj.get("_id").or_else(|| obj.get("id")).ok_or_else(|| {
        CairnError::invalid_input("Elasticsearch filter must specify `_id` (or `id`)")
    })?;
    let id_str = match raw_id {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => {
            return Err(CairnError::invalid_input(
                "Elasticsearch `_id` must be a string or number",
            ));
        }
    };
    validate_es_doc_id(&id_str)?;
    Ok(id_str)
}

/// Extract optional `_id` and clean source body (stripping `_id`/`_index`/`_score` meta keys)
/// from an insert/replace document JSON string.
pub fn parse_es_document_body(doc_json: &str) -> CairnResult<(Option<String>, Map<String, Value>)> {
    let parsed: Value = serde_json::from_str(doc_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid document JSON: {e}")))?;
    let Value::Object(mut obj) = parsed else {
        return Err(CairnError::invalid_input(
            "Elasticsearch document must be a JSON object",
        ));
    };

    let doc_id = match obj.remove("_id") {
        Some(Value::String(s)) if !s.is_empty() => {
            validate_es_doc_id(&s)?;
            Some(s)
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    obj.remove("_index");
    obj.remove("_score");
    Ok((doc_id, obj))
}

/// Build an NDJSON `_bulk` payload for a chunk of documents targeting `index`.
pub fn build_es_bulk_ndjson(index: &str, docs: &[String]) -> CairnResult<String> {
    validate_es_index(index)?;
    let mut ndjson = String::with_capacity(docs.len() * 128);
    for doc_str in docs {
        let (doc_id, body) = parse_es_document_body(doc_str)?;
        let mut meta = Map::new();
        meta.insert("_index".to_string(), Value::String(index.to_string()));
        if let Some(id) = doc_id {
            meta.insert("_id".to_string(), Value::String(id));
        }
        let mut action = Map::new();
        action.insert("index".to_string(), Value::Object(meta));
        ndjson.push_str(&serde_json::to_string(&Value::Object(action))?);
        ndjson.push('\n');
        ndjson.push_str(&serde_json::to_string(&Value::Object(body))?);
        ndjson.push('\n');
    }
    Ok(ndjson)
}

/// Parse `/_tasks?detailed=true` response into `ServerProcessEntry` rows.
pub fn parse_es_tasks(response: &Value) -> Vec<ServerProcessEntry> {
    let mut entries = Vec::new();
    let Some(nodes) = response.get("nodes").and_then(Value::as_object) else {
        return entries;
    };
    for (_node_id, node_val) in nodes {
        let node_name = node_val
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let Some(tasks) = node_val.get("tasks").and_then(Value::as_object) else {
            continue;
        };
        for (task_id, task_val) in tasks {
            let action = task_val
                .get("action")
                .and_then(Value::as_str)
                .map(str::to_string);
            let duration_ms = task_val
                .get("running_time_in_nanos")
                .and_then(Value::as_u64)
                .map(|ns| ns / 1_000_000);
            let desc = task_val
                .get("description")
                .and_then(Value::as_str)
                .map(Redactor::redact);
            let cancellable = task_val
                .get("cancellable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            entries.push(ServerProcessEntry {
                id: task_id.clone(),
                user: None,
                host: node_name.clone(),
                database: None,
                command: action,
                state: Some(if cancellable {
                    "running (cancellable)".to_string()
                } else {
                    "running".to_string()
                }),
                duration_ms,
                info: desc,
            });
        }
    }
    entries.sort_by_key(|a| std::cmp::Reverse(a.duration_ms));
    entries
}

/// Find the first task ID in `/_tasks` matching `X-Opaque-Id` header `opaque_id`.
pub fn find_es_task_id_by_opaque_id(response: &Value, opaque_id: &str) -> Option<String> {
    find_es_task_ids_by_opaque_id(response, opaque_id)
        .into_iter()
        .next()
}

/// Find ALL task IDs in `/_tasks` whose `X-Opaque-Id` header (matched case-insensitively by
/// header name, as proxies may normalize header casing) equals `opaque_id`.
pub fn find_es_task_ids_by_opaque_id(response: &Value, opaque_id: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(nodes) = response.get("nodes").and_then(Value::as_object) else {
        return ids;
    };
    for node_val in nodes.values() {
        let Some(tasks) = node_val.get("tasks").and_then(Value::as_object) else {
            continue;
        };
        for (task_id, task_val) in tasks {
            let matched = task_val
                .get("headers")
                .and_then(Value::as_object)
                .is_some_and(|headers| {
                    headers.iter().any(|(name, val)| {
                        name.eq_ignore_ascii_case("x-opaque-id")
                            && val.as_str().is_some_and(|v| v == opaque_id)
                    })
                });
            if matched {
                ids.push(task_id.clone());
            }
        }
    }
    ids.sort();
    ids
}

/// Build `ServerMetricsSnapshot` from `/_cluster/health` and optional `/_nodes/stats`.
pub fn build_es_metrics_snapshot(
    info: &EsClusterInfo,
    health: &Value,
    node_stats: Option<&Value>,
) -> ServerMetricsSnapshot {
    let mut metrics = Vec::new();
    let status = health
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let num_nodes = health
        .get("number_of_nodes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let active_shards = health
        .get("active_shards")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let active_primary = health
        .get("active_primary_shards")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let unassigned_shards = health
        .get("unassigned_shards")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    metrics.push(ServerMetricItem {
        key: "cluster_status".to_string(),
        label: "Cluster Health".to_string(),
        value: status.to_string(),
        unit: None,
        category: "Cluster".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "number_of_nodes".to_string(),
        label: "Nodes".to_string(),
        value: num_nodes.to_string(),
        unit: None,
        category: "Cluster".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "active_shards".to_string(),
        label: "Active Shards".to_string(),
        value: active_shards.to_string(),
        unit: None,
        category: "Cluster".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "active_primary_shards".to_string(),
        label: "Primary Shards".to_string(),
        value: active_primary.to_string(),
        unit: None,
        category: "Cluster".to_string(),
    });
    metrics.push(ServerMetricItem {
        key: "unassigned_shards".to_string(),
        label: "Unassigned Shards".to_string(),
        value: unassigned_shards.to_string(),
        unit: None,
        category: "Cluster".to_string(),
    });

    let mut total_docs = 0u64;
    let mut total_store_bytes = 0u64;
    let mut total_heap_used = 0u64;
    let mut total_heap_max = 0u64;
    let mut total_searches = 0u64;

    if let Some(nodes) = node_stats
        .and_then(|s| s.get("nodes"))
        .and_then(Value::as_object)
    {
        for node in nodes.values() {
            total_docs = total_docs.saturating_add(
                node.pointer("/indices/docs/count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            total_store_bytes = total_store_bytes.saturating_add(
                node.pointer("/indices/store/size_in_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            total_heap_used = total_heap_used.saturating_add(
                node.pointer("/jvm/mem/heap_used_in_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            total_heap_max = total_heap_max.saturating_add(
                node.pointer("/jvm/mem/heap_max_in_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            total_searches = total_searches.saturating_add(
                node.pointer("/indices/search/query_total")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        }

        metrics.push(ServerMetricItem {
            key: "docs_count".to_string(),
            label: "Total Documents".to_string(),
            value: total_docs.to_string(),
            unit: None,
            category: "Indices".to_string(),
        });
        metrics.push(ServerMetricItem {
            key: "store_size_bytes".to_string(),
            label: "Store Size".to_string(),
            value: total_store_bytes.to_string(),
            unit: Some("bytes".to_string()),
            category: "Storage".to_string(),
        });
        metrics.push(ServerMetricItem {
            key: "jvm_heap_used_bytes".to_string(),
            label: "JVM Heap Used".to_string(),
            value: total_heap_used.to_string(),
            unit: Some("bytes".to_string()),
            category: "Memory".to_string(),
        });
        if total_heap_max > 0 {
            let pct = (total_heap_used as f64) * 100.0 / (total_heap_max as f64);
            metrics.push(ServerMetricItem {
                key: "jvm_heap_used_pct".to_string(),
                label: "JVM Heap Utilization".to_string(),
                value: format!("{pct:.2}"),
                unit: Some("%".to_string()),
                category: "Memory".to_string(),
            });
        }
        metrics.push(ServerMetricItem {
            key: "search_query_total".to_string(),
            label: "Search Queries".to_string(),
            value: total_searches.to_string(),
            unit: None,
            category: "Throughput".to_string(),
        });
    }

    let summary = format!(
        "{} {} ({}) • health={} • {} nodes • {} active shards",
        info.distribution, info.version, info.cluster_name, status, num_nodes, active_shards
    );

    ServerMetricsSnapshot {
        engine: EngineId::Elasticsearch,
        summary,
        metrics,
        collected_at_ms: now_epoch_ms(),
    }
}
