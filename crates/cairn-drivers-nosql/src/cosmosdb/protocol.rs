//! Pure-Rust protocol helpers for Azure Cosmos DB NoSQL REST API (`x-ms-version: 2018-12-31`).
//!
//! Includes:
//! - RFC 1123 UTC `x-ms-date` formatting without external datetime crates
//! - HMAC-SHA256 Master Key authorization token generation (`type=master&ver=1.0&sig=...`)
//! - Microsoft Entra ID (Azure AD) authorization token formatting (`type=aad&ver=1.0&sig=...`)
//! - Parameterized Cosmos SQL query translation from JSON filters or direct `{"query": ...}`
//! - Partition key extraction & Cosmos resource ID validation

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use cairn_core::http_client::{hmac_sha256, percent_encode_query_component};
use cairn_core::{CairnError, CairnResult, DocumentQuerySpec, SecretString};
use serde_json::{Map, Value};

/// Azure Cosmos DB REST API version header value.
pub const COSMOS_API_VERSION: &str = "2018-12-31";

/// Default page size (`x-ms-max-item-count`) for Cosmos DB queries and listings.
pub const DEFAULT_COSMOS_PAGE_SIZE: u64 = 100;

/// Maximum page size allowed per Cosmos DB REST request.
pub const MAX_COSMOS_PAGE_SIZE: u64 = 1_000;

const DAYS_OF_WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Format the current UTC wall-clock time as an RFC 1123 timestamp (`Thu, 27 Apr 2017 00:51:12 GMT`).
pub fn format_rfc1123_date_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_rfc1123_date_from_unix_secs(secs)
}

/// Format Unix epoch seconds as an RFC 1123 UTC timestamp (`Thu, 27 Apr 2017 00:51:12 GMT`).
pub fn format_rfc1123_date_from_unix_secs(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    // 1970-01-01 was a Thursday (index 4 in Sun=0..Sat=6).
    let dow_idx = (days + 4).rem_euclid(7) as usize;
    let dow = DAYS_OF_WEEK.get(dow_idx).copied().unwrap_or("Thu");

    // Howard Hinnant civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    let month_name = MONTHS
        .get((month.saturating_sub(1)) as usize)
        .copied()
        .unwrap_or("Jan");

    format!("{dow}, {day:02} {month_name} {year:04} {hour:02}:{min:02}:{sec:02} GMT")
}

/// Build an Azure Cosmos DB Master Key `Authorization` header value using Pure-Rust HMAC-SHA256:
/// `type=master&ver=1.0&sig=<url-encoded base64(hmac_sha256(base64_decode(key), "{verb}\n{resourceType}\n{resourceLink}\n{date_lower}\n\n"))>`.
pub fn build_cosmos_master_key_auth(
    verb: &str,
    resource_type: &str,
    resource_link: &str,
    rfc1123_date: &str,
    master_key_b64: &SecretString,
) -> CairnResult<String> {
    let trimmed_key = master_key_b64.expose().trim();
    if trimmed_key.is_empty() {
        return Err(CairnError::invalid_input(
            "Cosmos DB master key cannot be empty",
        ));
    }

    let mut key_bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed_key.as_bytes())
        .map_err(|_| {
            CairnError::invalid_input("Cosmos DB master key must be valid standard base64")
        })?;

    let payload = format!(
        "{}\n{}\n{}\n{}\n\n",
        verb.trim().to_ascii_lowercase(),
        resource_type.trim().to_ascii_lowercase(),
        resource_link.trim_matches('/'),
        rfc1123_date.trim().to_ascii_lowercase(),
    );

    let mac = hmac_sha256(&key_bytes, payload.as_bytes());
    key_bytes.fill(0);

    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(mac);
    let encoded_sig = percent_encode_query_component(&sig_b64);
    Ok(format!("type=master&ver=1.0&sig={encoded_sig}"))
}

/// Build an Azure Cosmos DB Microsoft Entra ID (Azure AD) `Authorization` header value:
/// `type=aad&ver=1.0&sig=<url-encoded access_token>`.
pub fn build_cosmos_aad_auth(access_token: &SecretString) -> CairnResult<String> {
    let token = access_token.expose().trim();
    if token.is_empty() {
        return Err(CairnError::invalid_input(
            "Cosmos DB Entra ID access token cannot be empty",
        ));
    }
    let encoded = percent_encode_query_component(token);
    Ok(format!("type=aad&ver=1.0&sig={encoded}"))
}

/// Validate a Cosmos DB resource ID (database, container, or document `id`).
///
/// Cosmos DB forbids `/`, `\`, `?`, `#`, control characters, and empty/whitespace-only IDs.
pub fn validate_cosmos_resource_id<'a>(label: &str, raw: &'a str) -> CairnResult<&'a str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(format!(
            "Cosmos DB {label} cannot be empty"
        )));
    }
    if trimmed.len() > 255 {
        return Err(CairnError::invalid_input(format!(
            "Cosmos DB {label} exceeds 255 characters"
        )));
    }
    if trimmed
        .bytes()
        .any(|b| matches!(b, b'/' | b'\\' | b'?' | b'#' | 0x00..=0x1f | 0x7f))
    {
        return Err(CairnError::invalid_input(format!(
            "Cosmos DB {label} contains forbidden characters (`/`, `\\`, `?`, `#`, or control chars)"
        )));
    }
    Ok(trimmed)
}

/// Escape a Cosmos SQL string property identifier for bracket access: `c["foo"]`.
fn format_cosmos_field_path(field_path: &str) -> CairnResult<String> {
    let trimmed = field_path.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "Cosmos DB filter field name cannot be empty",
        ));
    }
    let mut expr = String::from("c");
    for seg in trimmed.split('.') {
        if seg.is_empty() || seg.bytes().any(|b| b.is_ascii_control()) {
            return Err(CairnError::invalid_input(format!(
                "invalid Cosmos DB field path `{field_path}`"
            )));
        }
        let escaped = seg.replace('\\', "\\\\").replace('"', "\\\"");
        expr.push_str(&format!("[\"{escaped}\"]"));
    }
    Ok(expr)
}

struct CosmosSqlParamBuilder {
    params: Vec<Value>,
}

impl CosmosSqlParamBuilder {
    fn new() -> Self {
        Self { params: Vec::new() }
    }

    fn bind(&mut self, value: Value) -> String {
        let name = format!("@p{}", self.params.len());
        self.params.push(serde_json::json!({
            "name": name,
            "value": value,
        }));
        name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CosmosFilterExpr {
    AlwaysTrue,
    AlwaysFalse,
    Clause(String),
}

fn is_raw_cosmos_select_query(raw_filter: &str) -> bool {
    let Some(prefix) = raw_filter.get(..6) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("SELECT") {
        return false;
    }
    match raw_filter.as_bytes().get(6) {
        None => true,
        Some(b) => b.is_ascii_whitespace() || *b == b'*',
    }
}

fn compile_filter_object(
    obj: &Map<String, Value>,
    params: &mut CosmosSqlParamBuilder,
) -> CairnResult<CosmosFilterExpr> {
    if obj.is_empty() {
        return Ok(CosmosFilterExpr::AlwaysTrue);
    }

    let mut clauses = Vec::new();
    let mut always_false = false;
    for (key, val) in obj {
        match key.as_str() {
            "$and" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Cosmos DB `$and` operator requires a JSON array")
                })?;
                let mut sub = Vec::new();
                let mut branch_false = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Cosmos DB `$and` array elements must be JSON objects",
                        )
                    })?;
                    match compile_filter_object(sub_obj, params)? {
                        CosmosFilterExpr::AlwaysTrue => {}
                        CosmosFilterExpr::AlwaysFalse => {
                            branch_false = true;
                        }
                        CosmosFilterExpr::Clause(c) => sub.push(format!("({c})")),
                    }
                }
                if branch_false {
                    always_false = true;
                } else if !sub.is_empty() {
                    clauses.push(format!("({})", sub.join(" AND ")));
                }
            }
            "$or" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Cosmos DB `$or` operator requires a JSON array")
                })?;
                let mut sub = Vec::new();
                let mut branch_true = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Cosmos DB `$or` array elements must be JSON objects",
                        )
                    })?;
                    match compile_filter_object(sub_obj, params)? {
                        CosmosFilterExpr::AlwaysTrue => {
                            branch_true = true;
                        }
                        CosmosFilterExpr::AlwaysFalse => {}
                        CosmosFilterExpr::Clause(c) => sub.push(format!("({c})")),
                    }
                }
                if branch_true {
                    // Disjunction with an unconditional branch is vacuously true.
                } else if sub.is_empty() {
                    // Empty `$or: []` (or all-false branches) matches 0 documents.
                    always_false = true;
                } else {
                    clauses.push(format!("({})", sub.join(" OR ")));
                }
            }
            "$nor" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Cosmos DB `$nor` operator requires a JSON array")
                })?;
                let mut sub = Vec::new();
                let mut branch_true = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Cosmos DB `$nor` array elements must be JSON objects",
                        )
                    })?;
                    match compile_filter_object(sub_obj, params)? {
                        CosmosFilterExpr::AlwaysTrue => {
                            branch_true = true;
                        }
                        CosmosFilterExpr::AlwaysFalse => {}
                        CosmosFilterExpr::Clause(c) => sub.push(format!("({c})")),
                    }
                }
                if branch_true {
                    // NOT (true OR ...) = false.
                    always_false = true;
                } else if !sub.is_empty() {
                    clauses.push(format!("NOT ({})", sub.join(" OR ")));
                }
                // Empty `$nor: []` (or all-false branches) is NOT(false) = true (no restriction).
            }
            other if other.starts_with('$') => {
                return Err(CairnError::invalid_input(format!(
                    "unsupported top-level Cosmos DB filter operator `{other}`"
                )));
            }
            field_name => {
                let path_expr = format_cosmos_field_path(field_name)?;
                if let Some(op_map) = val.as_object() {
                    let is_operator_obj =
                        !op_map.is_empty() && op_map.keys().all(|k| k.starts_with('$'));
                    if is_operator_obj {
                        for (op, op_val) in op_map {
                            match op.as_str() {
                                "$eq" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} = {p}"));
                                }
                                "$ne" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} != {p}"));
                                }
                                "$gt" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} > {p}"));
                                }
                                "$gte" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} >= {p}"));
                                }
                                "$lt" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} < {p}"));
                                }
                                "$lte" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("{path_expr} <= {p}"));
                                }
                                "$in" => {
                                    let arr = op_val.as_array().ok_or_else(|| {
                                        CairnError::invalid_input(
                                            "Cosmos DB `$in` operator requires a JSON array",
                                        )
                                    })?;
                                    if arr.is_empty() {
                                        always_false = true;
                                    } else {
                                        let mut placeholders = Vec::with_capacity(arr.len());
                                        for elem in arr {
                                            placeholders.push(params.bind(elem.clone()));
                                        }
                                        clauses.push(format!(
                                            "{path_expr} IN ({})",
                                            placeholders.join(", ")
                                        ));
                                    }
                                }
                                "$nin" => {
                                    let arr = op_val.as_array().ok_or_else(|| {
                                        CairnError::invalid_input(
                                            "Cosmos DB `$nin` operator requires a JSON array",
                                        )
                                    })?;
                                    if !arr.is_empty() {
                                        let mut placeholders = Vec::with_capacity(arr.len());
                                        for elem in arr {
                                            placeholders.push(params.bind(elem.clone()));
                                        }
                                        clauses.push(format!(
                                            "NOT ({path_expr} IN ({}))",
                                            placeholders.join(", ")
                                        ));
                                    }
                                }
                                "$contains" => {
                                    let p = params.bind(op_val.clone());
                                    clauses.push(format!("CONTAINS({path_expr}, {p})"));
                                }
                                "$exists" => {
                                    let want = op_val.as_bool().ok_or_else(|| {
                                        CairnError::invalid_input(
                                            "Cosmos DB `$exists` operator requires a boolean",
                                        )
                                    })?;
                                    if want {
                                        clauses.push(format!("IS_DEFINED({path_expr})"));
                                    } else {
                                        clauses.push(format!("NOT IS_DEFINED({path_expr})"));
                                    }
                                }
                                unsupported => {
                                    return Err(CairnError::invalid_input(format!(
                                        "unsupported Cosmos DB filter operator `{unsupported}`"
                                    )));
                                }
                            }
                        }
                        continue;
                    }
                }
                let p = params.bind(val.clone());
                clauses.push(format!("{path_expr} = {p}"));
            }
        }
    }

    if always_false {
        Ok(CosmosFilterExpr::AlwaysFalse)
    } else if clauses.is_empty() {
        Ok(CosmosFilterExpr::AlwaysTrue)
    } else {
        Ok(CosmosFilterExpr::Clause(clauses.join(" AND ")))
    }
}

/// Build an Azure Cosmos DB `application/query+json` request payload (`{"query": ..., "parameters": [...]}`)
/// from a `DocumentQuerySpec`.
///
/// Accepts EITHER:
/// 1. Direct Cosmos SQL JSON object: `{"query": "SELECT * FROM c WHERE ...", "parameters": [...]}`
/// 2. Direct Cosmos SQL text starting with `SELECT` (case-insensitive)
/// 3. Standard JSON filter object (`{}` or `{"status": "active", "age": {"$gte": 21}}`),
///    safely translated into parameterized Cosmos SQL with `@p0`, `@p1`, ...
pub fn build_cosmos_query_payload(spec: &DocumentQuerySpec) -> CairnResult<Value> {
    let raw_filter = spec.filter_json.trim();

    // Case 1: Raw SQL string starting with SELECT (UTF-8 char-boundary safe).
    if is_raw_cosmos_select_query(raw_filter) {
        return Ok(serde_json::json!({
            "query": raw_filter,
            "parameters": [],
        }));
    }

    let filter_obj: Map<String, Value> = if raw_filter.is_empty() {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(raw_filter).map_err(|e| {
            CairnError::invalid_input(format!("invalid Cosmos DB filter/query JSON: {e}"))
        })?;
        match parsed {
            Value::Object(map) => map,
            _ => {
                return Err(CairnError::invalid_input(
                    "Cosmos DB filter_json must be a JSON object or SELECT query",
                ));
            }
        }
    };

    // Case 2: Direct Cosmos SQL query envelope `{"query": "SELECT ...", "parameters": [...]}`
    if let Some(sql) = filter_obj.get("query").and_then(Value::as_str) {
        let trimmed_sql = sql.trim();
        if trimmed_sql.is_empty() {
            return Err(CairnError::invalid_input(
                "Cosmos DB `query` string cannot be empty",
            ));
        }
        let parameters = match filter_obj.get("parameters") {
            Some(Value::Array(arr)) => Value::Array(arr.clone()),
            Some(_) => {
                return Err(CairnError::invalid_input(
                    "Cosmos DB `parameters` must be a JSON array of `{name, value}` objects",
                ));
            }
            None => Value::Array(Vec::new()),
        };
        return Ok(serde_json::json!({
            "query": trimmed_sql,
            "parameters": parameters,
        }));
    }

    // Case 3: JSON filter -> parameterized Cosmos SQL
    let mut select_clause = String::from("SELECT");
    if let Some(limit) = spec.limit {
        if limit > 0 {
            select_clause.push_str(&format!(" TOP {limit}"));
        }
    }

    let projection_expr = match spec
        .projection_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => "*".to_string(),
        Some(raw_proj) => {
            let parsed: Value = serde_json::from_str(raw_proj).map_err(|e| {
                CairnError::invalid_input(format!("invalid Cosmos DB projection JSON: {e}"))
            })?;
            let obj = parsed.as_object().ok_or_else(|| {
                CairnError::invalid_input("Cosmos DB projection_json must be a JSON object")
            })?;
            let mut fields = Vec::new();
            for (k, v) in obj {
                let include = v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0);
                if include {
                    fields.push(format_cosmos_field_path(k)?);
                }
            }
            if fields.is_empty() {
                "*".to_string()
            } else {
                fields.join(", ")
            }
        }
    };

    let mut sql = format!("{select_clause} {projection_expr} FROM c");
    let mut params = CosmosSqlParamBuilder::new();
    match compile_filter_object(&filter_obj, &mut params)? {
        CosmosFilterExpr::AlwaysTrue => {}
        CosmosFilterExpr::AlwaysFalse => {
            sql.push_str(" WHERE 1 = 0");
            params.params.clear();
        }
        CosmosFilterExpr::Clause(where_clause) => {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clause);
        }
    }

    if let Some(raw_sort) = spec
        .sort_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed: Value = serde_json::from_str(raw_sort)
            .map_err(|e| CairnError::invalid_input(format!("invalid Cosmos DB sort JSON: {e}")))?;
        let obj = parsed.as_object().ok_or_else(|| {
            CairnError::invalid_input("Cosmos DB sort_json must be a JSON object")
        })?;
        let mut order_terms = Vec::new();
        for (k, v) in obj {
            let path_expr = format_cosmos_field_path(k)?;
            let dir = match v {
                Value::Number(n) if n.as_i64().is_some_and(|i| i < 0) => "DESC",
                Value::String(s) if s.eq_ignore_ascii_case("desc") => "DESC",
                _ => "ASC",
            };
            order_terms.push(format!("{path_expr} {dir}"));
        }
        if !order_terms.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&order_terms.join(", "));
        }
    }

    Ok(serde_json::json!({
        "query": sql,
        "parameters": params.params,
    }))
}

/// Read a nested JSON value at a Cosmos DB partition key path (e.g. `"/tenant/id"`).
pub fn get_cosmos_path_value<'a>(doc: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let trimmed = path.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut cursor: Option<&Value> = None;
    for (idx, seg) in trimmed.split('/').enumerate() {
        if idx == 0 {
            cursor = doc.get(seg);
        } else {
            cursor = cursor.and_then(|v| v.get(seg));
        }
    }
    cursor
}

/// Set a nested JSON value at a Cosmos DB partition key path (e.g. `"/tenant/id"`),
/// creating intermediate JSON objects as needed.
pub fn set_cosmos_path_value(
    doc: &mut Map<String, Value>,
    path: &str,
    value: Value,
) -> CairnResult<()> {
    let trimmed = path.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "Cosmos DB partition key path cannot be empty",
        ));
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err(CairnError::invalid_input(format!(
            "invalid Cosmos DB partition key path `{path}`"
        )));
    }
    let mut current = doc;
    for seg in &segments[..segments.len() - 1] {
        let entry = current
            .entry((*seg).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        current = entry.as_object_mut().ok_or_else(|| {
            CairnError::invalid_input(format!(
                "cannot set Cosmos DB partition key `{path}` because `{seg}` is not a JSON object"
            ))
        })?;
    }
    if let Some(last) = segments.last() {
        current.insert((*last).to_string(), value);
    }
    Ok(())
}

/// Extract the Cosmos DB partition key header JSON array (`x-ms-documentdb-partitionkey`)
/// from a document or filter object using the container's partition key paths (e.g. `["/pk"]`).
///
/// Falls back to `["/id"]` if `partition_key_paths` is empty.
pub fn extract_cosmos_partition_key_header(
    doc: &Map<String, Value>,
    partition_key_paths: &[String],
) -> CairnResult<String> {
    let default_paths = ["/id".to_string()];
    let paths: &[String] = if partition_key_paths.is_empty() {
        &default_paths
    } else {
        partition_key_paths
    };

    let mut values = Vec::with_capacity(paths.len());
    for path in paths {
        match get_cosmos_path_value(doc, path) {
            Some(v) => values.push(v.clone()),
            None => {
                // Cosmos DB represents an undefined partition key component as `{}` in the header.
                values.push(Value::Object(Map::new()));
            }
        }
    }

    serde_json::to_string(&Value::Array(values)).map_err(|e| {
        CairnError::protocol(format!(
            "failed to serialize Cosmos partition key header: {e}"
        ))
    })
}

/// Parse container partition key paths (e.g. `["/tenantId"]`) from a Cosmos container JSON object.
pub fn parse_cosmos_partition_key_paths(coll_json: &Value) -> Vec<String> {
    coll_json
        .pointer("/partitionKey/paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract document `id` from a JSON object (checking `"id"` first, then `"_id"`).
pub fn extract_cosmos_doc_id(obj: &Map<String, Value>) -> CairnResult<String> {
    let raw = obj
        .get("id")
        .or_else(|| obj.get("_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CairnError::invalid_input(
                "Cosmos DB document operation requires a non-empty string `id` field",
            )
        })?;
    Ok(validate_cosmos_resource_id("document id", raw)?.to_string())
}
