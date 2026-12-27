//! Lossless Google Cloud Firestore REST API v1 `Value` <-> Extended JSON codec and
//! `StructuredQuery` builder.
//!
//! Supported Firestore Value variants (round-trip lossless):
//! - `nullValue`      <-> `null`
//! - `booleanValue`   <-> `true` / `false`
//! - `integerValue`   <-> JSON integer (when within JS safe range `±(2^53 - 1)`) or `{"$numberLong": "<i64>"}`
//! - `doubleValue`    <-> JSON float or `{"$numberDouble": "NaN" | "Infinity" | "-Infinity"}`
//! - `stringValue`    <-> JSON string
//! - `timestampValue` <-> `{"$date": "<RFC3339>"}`
//! - `bytesValue`     <-> `{"$binary": {"base64": "<b64>", "subType": "00"}}`
//! - `geoPointValue`  <-> `{"$geoPoint": {"latitude": <f64>, "longitude": <f64>}}`
//! - `referenceValue` <-> `{"$ref": "projects/.../databases/.../documents/..."}`
//! - `arrayValue`     <-> JSON array
//! - `mapValue`       <-> JSON object

use cairn_core::{CairnError, CairnResult, DocumentQuerySpec};
use serde_json::{Map, Number, Value};

/// Maximum integer representable losslessly in IEEE-754 double / JavaScript `Number` (`2^53 - 1`).
pub const MAX_JS_SAFE_INT: i64 = 9_007_199_254_740_991;

/// Minimum integer representable losslessly in IEEE-754 double / JavaScript `Number` (`-(2^53 - 1)`).
pub const MIN_JS_SAFE_INT: i64 = -9_007_199_254_740_991;

/// Extended JSON envelope key used to preserve user-authored Firestore fields whose names
/// collide with internal document metadata keys (`_id`, `_name`, `_createTime`, `_updateTime`,
/// or `$firestoreUserFields` itself) without overwriting authoritative document identity.
pub const FIRESTORE_USER_FIELDS_KEY: &str = "$firestoreUserFields";

/// Internal metadata keys attached when decoding Firestore documents into Extended JSON.
const INTERNAL_DOC_META_KEYS: &[&str] = &[
    "_id",
    "_name",
    "_createTime",
    "_updateTime",
    FIRESTORE_USER_FIELDS_KEY,
];

/// Validate a Firestore project ID, database ID, collection ID, or document ID segment.
pub fn validate_firestore_segment<'a>(label: &str, raw: &'a str) -> CairnResult<&'a str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(format!(
            "Firestore {label} cannot be empty"
        )));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(CairnError::invalid_input(format!(
            "Firestore {label} cannot be `.` or `..`"
        )));
    }
    if trimmed
        .bytes()
        .any(|b| matches!(b, b'/' | b'\\' | b'?' | b'#' | 0x00..=0x1f | 0x7f))
    {
        return Err(CairnError::invalid_input(format!(
            "Firestore {label} contains forbidden characters (`/`, `\\`, `?`, `#`, or control chars)"
        )));
    }
    Ok(trimmed)
}

/// Validate a Firestore collection path (single collection ID or nested subcollection path like `users/u1/orders`).
pub fn validate_firestore_collection_path(raw: &str) -> CairnResult<Vec<String>> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "Firestore collection path cannot be empty",
        ));
    }
    let mut segments = Vec::new();
    for seg in trimmed.split('/') {
        let valid = validate_firestore_segment("collection segment", seg)?;
        segments.push(valid.to_string());
    }
    if segments.len() % 2 == 0 {
        return Err(CairnError::invalid_input(
            "Firestore collection path must have an odd number of segments (e.g. `users` or `users/u1/orders`)",
        ));
    }
    Ok(segments)
}

/// Decode a Firestore REST API v1 `Value` object into Extended JSON.
pub fn firestore_value_to_ext_json(val: &Value) -> CairnResult<Value> {
    let obj = val.as_object().ok_or_else(|| {
        CairnError::protocol("Firestore Value must be a JSON object with a typed value field")
    })?;

    if obj.contains_key("nullValue") {
        return Ok(Value::Null);
    }

    if let Some(b) = obj.get("booleanValue").and_then(Value::as_bool) {
        return Ok(Value::Bool(b));
    }

    if let Some(raw_int) = obj.get("integerValue") {
        let int_str = match raw_int {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(CairnError::protocol(
                    "Firestore `integerValue` must be a string or integer",
                ));
            }
        };
        if let Ok(parsed) = int_str.parse::<i64>() {
            if (MIN_JS_SAFE_INT..=MAX_JS_SAFE_INT).contains(&parsed) {
                return Ok(Value::Number(parsed.into()));
            }
        }
        return Ok(serde_json::json!({ "$numberLong": int_str }));
    }

    if let Some(raw_double) = obj.get("doubleValue") {
        return match raw_double {
            Value::Number(n) => Ok(Value::Number(n.clone())),
            Value::String(s) => Ok(serde_json::json!({ "$numberDouble": s })),
            _ => Err(CairnError::protocol(
                "Firestore `doubleValue` must be a number or special float string",
            )),
        };
    }

    if let Some(s) = obj.get("stringValue").and_then(Value::as_str) {
        return Ok(Value::String(s.to_string()));
    }

    if let Some(ts) = obj.get("timestampValue").and_then(Value::as_str) {
        return Ok(serde_json::json!({ "$date": ts }));
    }

    if let Some(b64) = obj.get("bytesValue").and_then(Value::as_str) {
        return Ok(serde_json::json!({
            "$binary": {
                "base64": b64,
                "subType": "00"
            }
        }));
    }

    if let Some(gp) = obj.get("geoPointValue").and_then(Value::as_object) {
        let lat = gp.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
        let lng = gp.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);
        return Ok(serde_json::json!({
            "$geoPoint": {
                "latitude": lat,
                "longitude": lng
            }
        }));
    }

    if let Some(reference) = obj.get("referenceValue").and_then(Value::as_str) {
        return Ok(serde_json::json!({ "$ref": reference }));
    }

    if let Some(arr_obj) = obj.get("arrayValue").and_then(Value::as_object) {
        let items = arr_obj
            .get("values")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(firestore_value_to_ext_json(item)?);
        }
        return Ok(Value::Array(out));
    }

    if let Some(map_obj) = obj.get("mapValue").and_then(Value::as_object) {
        let mut out = Map::new();
        if let Some(fields) = map_obj.get("fields").and_then(Value::as_object) {
            for (k, v) in fields {
                out.insert(k.clone(), firestore_value_to_ext_json(v)?);
            }
        }
        return Ok(Value::Object(out));
    }

    Err(CairnError::protocol(
        "unrecognized Firestore Value representation",
    ))
}

/// Encode an Extended JSON value into a Firestore REST API v1 typed `Value` object.
pub fn ext_json_to_firestore_value(val: &Value) -> CairnResult<Value> {
    match val {
        Value::Null => Ok(serde_json::json!({ "nullValue": null })),
        Value::Bool(b) => Ok(serde_json::json!({ "booleanValue": *b })),
        Value::String(s) => Ok(serde_json::json!({ "stringValue": s })),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(serde_json::json!({ "integerValue": i.to_string() }))
            } else if let Some(u) = n.as_u64() {
                if u <= i64::MAX as u64 {
                    Ok(serde_json::json!({ "integerValue": u.to_string() }))
                } else {
                    Ok(serde_json::json!({ "doubleValue": u as f64 }))
                }
            } else if let Some(f) = n.as_f64() {
                Ok(serde_json::json!({ "doubleValue": f }))
            } else {
                Err(CairnError::invalid_input(
                    "unsupported JSON numeric value for Firestore",
                ))
            }
        }
        Value::Array(items) => {
            let mut encoded = Vec::with_capacity(items.len());
            for item in items {
                encoded.push(ext_json_to_firestore_value(item)?);
            }
            if encoded.is_empty() {
                Ok(serde_json::json!({ "arrayValue": {} }))
            } else {
                Ok(serde_json::json!({ "arrayValue": { "values": encoded } }))
            }
        }
        Value::Object(map) => {
            // Check single-key Extended JSON wrappers first.
            if map.len() == 1 {
                if let Some(raw_long) = map.get("$numberLong") {
                    let s = match raw_long {
                        Value::String(s) => s.trim().to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => {
                            return Err(CairnError::invalid_input(
                                "`$numberLong` value must be an integer string",
                            ));
                        }
                    };
                    let parsed: i64 = s.parse().map_err(|_| {
                        CairnError::invalid_input(format!(
                            "invalid 64-bit integer in `$numberLong`: `{s}`"
                        ))
                    })?;
                    return Ok(serde_json::json!({ "integerValue": parsed.to_string() }));
                }

                if let Some(raw_double) = map.get("$numberDouble") {
                    let s = raw_double.as_str().ok_or_else(|| {
                        CairnError::invalid_input("`$numberDouble` value must be a string")
                    })?;
                    let trimmed = s.trim();
                    if matches!(trimmed, "NaN" | "Infinity" | "-Infinity") {
                        return Ok(serde_json::json!({ "doubleValue": trimmed }));
                    }
                    let f: f64 = trimmed.parse().map_err(|_| {
                        CairnError::invalid_input(format!(
                            "invalid floating-point number in `$numberDouble`: `{trimmed}`"
                        ))
                    })?;
                    let num = Number::from_f64(f).ok_or_else(|| {
                        CairnError::invalid_input("non-finite float in `$numberDouble`")
                    })?;
                    return Ok(serde_json::json!({ "doubleValue": Value::Number(num) }));
                }

                if let Some(raw_date) = map.get("$date") {
                    let ts = match raw_date {
                        Value::String(s) => s.trim().to_string(),
                        Value::Object(inner) => {
                            let ms_str = inner
                                .get("$numberLong")
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    CairnError::invalid_input(
                                        "`$date` object must contain `$numberLong` epoch ms",
                                    )
                                })?;
                            let ms: i64 = ms_str.trim().parse().map_err(|_| {
                                CairnError::invalid_input("invalid epoch ms in `$date.$numberLong`")
                            })?;
                            format_rfc3339_from_epoch_ms(ms)?
                        }
                        Value::Number(n) => {
                            let ms = n.as_i64().ok_or_else(|| {
                                CairnError::invalid_input("invalid numeric epoch ms in `$date`")
                            })?;
                            format_rfc3339_from_epoch_ms(ms)?
                        }
                        _ => {
                            return Err(CairnError::invalid_input(
                                "`$date` must be an RFC 3339 string or epoch milliseconds",
                            ));
                        }
                    };
                    if ts.is_empty() {
                        return Err(CairnError::invalid_input(
                            "`$date` timestamp cannot be empty",
                        ));
                    }
                    return Ok(serde_json::json!({ "timestampValue": ts }));
                }

                if let Some(raw_bin) = map.get("$binary") {
                    let b64 = match raw_bin {
                        Value::Object(inner) => {
                            inner.get("base64").and_then(Value::as_str).ok_or_else(|| {
                                CairnError::invalid_input("`$binary` object must contain `base64`")
                            })?
                        }
                        Value::String(s) => s.as_str(),
                        _ => {
                            return Err(CairnError::invalid_input(
                                "`$binary` must be `{base64, subType}` or base64 string",
                            ));
                        }
                    };
                    return Ok(serde_json::json!({ "bytesValue": b64 }));
                }

                if let Some(raw_bytes) = map.get("$bytes").and_then(Value::as_str) {
                    return Ok(serde_json::json!({ "bytesValue": raw_bytes }));
                }

                if let Some(raw_gp) = map.get("$geoPoint").and_then(Value::as_object) {
                    let lat = raw_gp
                        .get("latitude")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| {
                            CairnError::invalid_input("`$geoPoint` requires numeric `latitude`")
                        })?;
                    let lng = raw_gp
                        .get("longitude")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| {
                            CairnError::invalid_input("`$geoPoint` requires numeric `longitude`")
                        })?;
                    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
                        return Err(CairnError::invalid_input(
                            "`$geoPoint` latitude must be in [-90, 90] and longitude in [-180, 180]",
                        ));
                    }
                    return Ok(serde_json::json!({
                        "geoPointValue": {
                            "latitude": lat,
                            "longitude": lng
                        }
                    }));
                }

                if let Some(raw_ref) = map.get("$ref").and_then(Value::as_str) {
                    let trimmed = raw_ref.trim();
                    if trimmed.is_empty() {
                        return Err(CairnError::invalid_input("`$ref` path cannot be empty"));
                    }
                    return Ok(serde_json::json!({ "referenceValue": trimmed }));
                }
            }

            let mut fields = Map::with_capacity(map.len());
            for (k, v) in map {
                fields.insert(k.clone(), ext_json_to_firestore_value(v)?);
            }
            if fields.is_empty() {
                Ok(serde_json::json!({ "mapValue": {} }))
            } else {
                Ok(serde_json::json!({ "mapValue": { "fields": Value::Object(fields) } }))
            }
        }
    }
}

/// Decode a Firestore REST API v1 `Document` object into a flat Extended JSON object
/// containing authoritative `_id`, `_name`, optional `_createTime`/`_updateTime`, and all decoded
/// user fields.
///
/// Any user-authored Firestore fields whose keys collide with internal metadata keys (`_id`,
/// `_name`, `_createTime`, `_updateTime`, or `$firestoreUserFields`) are preserved losslessly
/// inside [`FIRESTORE_USER_FIELDS_KEY`] instead of overwriting the real Firestore document identity.
pub fn firestore_document_to_ext_json(doc: &Value) -> CairnResult<Value> {
    let obj = doc
        .as_object()
        .ok_or_else(|| CairnError::protocol("Firestore document must be a JSON object"))?;

    let mut out = Map::new();
    let mut colliding_user_fields = Map::new();

    if let Some(fields) = obj.get("fields").and_then(Value::as_object) {
        for (k, v) in fields {
            let decoded = firestore_value_to_ext_json(v)?;
            if INTERNAL_DOC_META_KEYS.contains(&k.as_str()) {
                colliding_user_fields.insert(k.clone(), decoded);
            } else {
                out.insert(k.clone(), decoded);
            }
        }
    }

    // Authoritative Firestore document metadata is always written after user fields so user
    // fields named `_id` or `_name` can never clobber the real document ID / resource path.
    if let Some(full_name) = obj.get("name").and_then(Value::as_str) {
        if let Some(doc_id) = full_name.rsplit('/').next().filter(|s| !s.is_empty()) {
            out.insert("_id".to_string(), Value::String(doc_id.to_string()));
        }
        out.insert("_name".to_string(), Value::String(full_name.to_string()));
    }
    if let Some(ct) = obj.get("createTime").and_then(Value::as_str) {
        out.insert("_createTime".to_string(), Value::String(ct.to_string()));
    }
    if let Some(ut) = obj.get("updateTime").and_then(Value::as_str) {
        out.insert("_updateTime".to_string(), Value::String(ut.to_string()));
    }
    if !colliding_user_fields.is_empty() {
        out.insert(
            FIRESTORE_USER_FIELDS_KEY.to_string(),
            Value::Object(colliding_user_fields),
        );
    }

    Ok(Value::Object(out))
}

/// Encode an Extended JSON document object into a Firestore REST API v1 `{"fields": {...}}` map.
///
/// Strips internal metadata keys (`_id`, `_name`, `_createTime`, `_updateTime`) so they are not
/// duplicated as document fields, restores any colliding user fields preserved under
/// [`FIRESTORE_USER_FIELDS_KEY`], and returns `(optional_doc_id, fields_map)`.
pub fn ext_json_to_firestore_fields(
    doc_obj: &Map<String, Value>,
) -> CairnResult<(Option<String>, Map<String, Value>)> {
    let explicit_id = doc_obj
        .get("_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut fields = Map::new();
    for (k, v) in doc_obj {
        if INTERNAL_DOC_META_KEYS.contains(&k.as_str()) {
            continue;
        }
        fields.insert(k.clone(), ext_json_to_firestore_value(v)?);
    }

    if let Some(preserved_val) = doc_obj.get(FIRESTORE_USER_FIELDS_KEY) {
        let preserved = preserved_val.as_object().ok_or_else(|| {
            CairnError::invalid_input(format!(
                "Firestore `{FIRESTORE_USER_FIELDS_KEY}` must be a JSON object"
            ))
        })?;
        for (uk, uv) in preserved {
            let encoded = ext_json_to_firestore_value(uv)?;
            fields.entry(uk.clone()).or_insert(encoded);
        }
    }

    Ok((explicit_id, fields))
}

/// Extract a Firestore document ID from a filter JSON object (`{"_id": "..."}`, `{"id": "..."}`,
/// or `{"_name": "projects/.../documents/<coll>/<docId>"}`).
pub fn extract_firestore_doc_id(filter_obj: &Map<String, Value>) -> CairnResult<String> {
    if let Some(id) = filter_obj
        .get("_id")
        .or_else(|| filter_obj.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(validate_firestore_segment("document id", id)?.to_string());
    }
    if let Some(full_name) = filter_obj
        .get("_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(last) = full_name.rsplit('/').next().filter(|s| !s.is_empty()) {
            return Ok(validate_firestore_segment("document id", last)?.to_string());
        }
    }
    Err(CairnError::invalid_input(
        "Firestore mutation requires a document `_id` (or `id` / `_name`) in filter_json",
    ))
}

/// Result of compiling a `DocumentQuerySpec` into a Firestore REST API v1 `:runQuery` request.
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledFirestoreQuery {
    /// Filter is statically unsatisfiable (e.g. `{"$or": []}` or `{"$and": [{"a": 1}, {"$or": []}]}`).
    /// Callers may short-circuit and return 0 documents without hitting Firestore.
    MatchNone,
    /// Valid `{"structuredQuery": ...}` payload strictly scoped to `spec.collection`.
    Query(Value),
}

#[derive(Debug, Clone, PartialEq)]
enum CompiledFirestoreFilter {
    AlwaysTrue,
    AlwaysFalse,
    Filter(Value),
}

/// Validate a raw `structuredQuery` passthrough object so it cannot escape `spec.collection`
/// (bypassing collection-scoped `PreExecutionPolicy` or audit logging).
fn validate_and_bind_structured_query(sq: &Value, leaf_collection: &str) -> CairnResult<Value> {
    let mut sq_obj = sq
        .as_object()
        .ok_or_else(|| {
            CairnError::invalid_input("Firestore `structuredQuery` must be a JSON object")
        })?
        .clone();

    match sq_obj.get("from") {
        None | Some(Value::Null) => {
            sq_obj.insert(
                "from".to_string(),
                serde_json::json!([{ "collectionId": leaf_collection }]),
            );
        }
        Some(Value::Array(entries)) => {
            if entries.is_empty() {
                return Err(CairnError::invalid_input(
                    "Firestore `structuredQuery.from` cannot be empty",
                ));
            }
            for entry in entries {
                let entry_map = entry.as_object().ok_or_else(|| {
                    CairnError::invalid_input(
                        "Firestore `structuredQuery.from` entries must be JSON objects",
                    )
                })?;
                let coll_id = entry_map
                    .get("collectionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input(
                            "Firestore `structuredQuery.from` entries must specify a non-empty `collectionId`",
                        )
                    })?;
                if coll_id != leaf_collection {
                    return Err(CairnError::policy_denied(format!(
                        "Firestore `structuredQuery.from` targets collection `{coll_id}`, which does not match authorized collection `{leaf_collection}`"
                    )));
                }
                if let Some(all_desc_val) = entry_map.get("allDescendants") {
                    let all_desc = all_desc_val.as_bool().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Firestore `structuredQuery.from[].allDescendants` must be a boolean",
                        )
                    })?;
                    if all_desc {
                        return Err(CairnError::policy_denied(
                            "Firestore `structuredQuery.from[].allDescendants: true` is denied because collection-group queries escape collection-scoped policy enforcement",
                        ));
                    }
                }
            }
        }
        Some(_) => {
            return Err(CairnError::invalid_input(
                "Firestore `structuredQuery.from` must be a JSON array",
            ));
        }
    }

    Ok(serde_json::json!({ "structuredQuery": Value::Object(sq_obj) }))
}

fn build_impossible_firestore_structured_query(leaf_collection: &str) -> Value {
    serde_json::json!({
        "structuredQuery": {
            "from": [{ "collectionId": leaf_collection }],
            "where": {
                "compositeFilter": {
                    "op": "AND",
                    "filters": [
                        {
                            "unaryFilter": {
                                "op": "IS_NULL",
                                "field": { "fieldPath": "__cairn_never__" }
                            }
                        },
                        {
                            "unaryFilter": {
                                "op": "IS_NOT_NULL",
                                "field": { "fieldPath": "__cairn_never__" }
                            }
                        }
                    ]
                }
            },
            "limit": 0
        }
    })
}

/// Compile a `DocumentQuerySpec` into a Firestore REST API v1 `:runQuery` plan, distinguishing
/// statically unsatisfiable filters (`MatchNone`, e.g. `{"$or": []}`) from executable queries.
pub fn compile_firestore_structured_query(
    spec: &DocumentQuerySpec,
) -> CairnResult<CompiledFirestoreQuery> {
    let coll_segments = validate_firestore_collection_path(&spec.collection)?;
    let leaf_collection = coll_segments
        .last()
        .cloned()
        .ok_or_else(|| CairnError::invalid_input("Firestore collection cannot be empty"))?;

    let raw_filter = spec.filter_json.trim();
    let filter_obj: Map<String, Value> = if raw_filter.is_empty() {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(raw_filter).map_err(|e| {
            CairnError::invalid_input(format!("invalid Firestore filter JSON: {e}"))
        })?;
        match parsed {
            Value::Object(map) => map,
            _ => {
                return Err(CairnError::invalid_input(
                    "Firestore filter_json must be a JSON object",
                ));
            }
        }
    };

    // Allow passing an explicit `{"structuredQuery": {...}}` passthrough, strictly bound to `spec.collection`.
    if let Some(sq) = filter_obj.get("structuredQuery") {
        let bound = validate_and_bind_structured_query(sq, &leaf_collection)?;
        return Ok(CompiledFirestoreQuery::Query(bound));
    }

    let mut sq = Map::new();
    sq.insert(
        "from".to_string(),
        serde_json::json!([{ "collectionId": leaf_collection }]),
    );

    let compiled_filter = compile_firestore_filter(&filter_obj)?;

    if let Some(raw_proj) = spec
        .projection_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed: Value = serde_json::from_str(raw_proj).map_err(|e| {
            CairnError::invalid_input(format!("invalid Firestore projection JSON: {e}"))
        })?;
        let obj = parsed.as_object().ok_or_else(|| {
            CairnError::invalid_input("Firestore projection_json must be a JSON object")
        })?;
        let mut fields = Vec::new();
        for (k, v) in obj {
            let include = v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0);
            if include {
                fields.push(serde_json::json!({ "fieldPath": k }));
            }
        }
        if !fields.is_empty() {
            sq.insert(
                "select".to_string(),
                serde_json::json!({ "fields": fields }),
            );
        }
    }

    if let Some(raw_sort) = spec
        .sort_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed: Value = serde_json::from_str(raw_sort)
            .map_err(|e| CairnError::invalid_input(format!("invalid Firestore sort JSON: {e}")))?;
        let obj = parsed.as_object().ok_or_else(|| {
            CairnError::invalid_input("Firestore sort_json must be a JSON object")
        })?;
        let mut order_by = Vec::new();
        for (k, v) in obj {
            let dir = match v {
                Value::Number(n) if n.as_i64().is_some_and(|i| i < 0) => "DESCENDING",
                Value::String(s)
                    if s.eq_ignore_ascii_case("desc") || s.eq_ignore_ascii_case("descending") =>
                {
                    "DESCENDING"
                }
                _ => "ASCENDING",
            };
            order_by.push(serde_json::json!({
                "field": { "fieldPath": k },
                "direction": dir
            }));
        }
        if !order_by.is_empty() {
            sq.insert("orderBy".to_string(), Value::Array(order_by));
        }
    }

    match compiled_filter {
        CompiledFirestoreFilter::AlwaysFalse => return Ok(CompiledFirestoreQuery::MatchNone),
        CompiledFirestoreFilter::AlwaysTrue => {}
        CompiledFirestoreFilter::Filter(where_filter) => {
            sq.insert("where".to_string(), where_filter);
        }
    }

    if let Some(limit) = spec.limit {
        let capped = i32::try_from(limit).unwrap_or(i32::MAX);
        sq.insert("limit".to_string(), Value::Number(capped.into()));
    }

    Ok(CompiledFirestoreQuery::Query(
        serde_json::json!({ "structuredQuery": Value::Object(sq) }),
    ))
}

/// Build a Firestore REST API v1 `:runQuery` request body (`{"structuredQuery": ...}`)
/// from a `DocumentQuerySpec`.
///
/// Statically unsatisfiable filters (such as `{"$or": []}`) never degenerate into an unfiltered
/// scan: they emit an explicit impossible predicate with `limit: 0`.
pub fn build_firestore_structured_query(spec: &DocumentQuerySpec) -> CairnResult<Value> {
    let coll_segments = validate_firestore_collection_path(&spec.collection)?;
    let leaf_collection = coll_segments
        .last()
        .cloned()
        .ok_or_else(|| CairnError::invalid_input("Firestore collection cannot be empty"))?;

    match compile_firestore_structured_query(spec)? {
        CompiledFirestoreQuery::Query(body) => Ok(body),
        CompiledFirestoreQuery::MatchNone => Ok(build_impossible_firestore_structured_query(
            &leaf_collection,
        )),
    }
}

fn compile_firestore_filter(obj: &Map<String, Value>) -> CairnResult<CompiledFirestoreFilter> {
    if obj.is_empty() {
        return Ok(CompiledFirestoreFilter::AlwaysTrue);
    }

    let mut filters = Vec::new();
    let mut always_false = false;
    for (key, val) in obj {
        match key.as_str() {
            "$and" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Firestore `$and` operator requires a JSON array")
                })?;
                let mut sub = Vec::new();
                let mut branch_false = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Firestore `$and` array elements must be JSON objects",
                        )
                    })?;
                    match compile_firestore_filter(sub_obj)? {
                        CompiledFirestoreFilter::AlwaysTrue => {}
                        CompiledFirestoreFilter::AlwaysFalse => {
                            branch_false = true;
                        }
                        CompiledFirestoreFilter::Filter(f) => sub.push(f),
                    }
                }
                if branch_false {
                    always_false = true;
                } else if sub.len() == 1 {
                    if let Some(single) = sub.into_iter().next() {
                        filters.push(single);
                    }
                } else if !sub.is_empty() {
                    filters.push(serde_json::json!({
                        "compositeFilter": {
                            "op": "AND",
                            "filters": sub
                        }
                    }));
                }
            }
            "$or" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Firestore `$or` operator requires a JSON array")
                })?;
                let mut sub = Vec::new();
                let mut branch_true = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Firestore `$or` array elements must be JSON objects",
                        )
                    })?;
                    match compile_firestore_filter(sub_obj)? {
                        CompiledFirestoreFilter::AlwaysTrue => {
                            branch_true = true;
                        }
                        CompiledFirestoreFilter::AlwaysFalse => {}
                        CompiledFirestoreFilter::Filter(f) => sub.push(f),
                    }
                }
                if branch_true {
                    // Disjunction with an unconditional branch matches all documents.
                } else if sub.is_empty() {
                    // Empty `$or: []` (or all-false branches) matches 0 documents.
                    always_false = true;
                } else if sub.len() == 1 {
                    if let Some(single) = sub.into_iter().next() {
                        filters.push(single);
                    }
                } else {
                    filters.push(serde_json::json!({
                        "compositeFilter": {
                            "op": "OR",
                            "filters": sub
                        }
                    }));
                }
            }
            "$nor" => {
                let arr = val.as_array().ok_or_else(|| {
                    CairnError::invalid_input("Firestore `$nor` operator requires a JSON array")
                })?;
                let mut has_non_trivial = false;
                let mut branch_true = false;
                for item in arr {
                    let sub_obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "Firestore `$nor` array elements must be JSON objects",
                        )
                    })?;
                    match compile_firestore_filter(sub_obj)? {
                        CompiledFirestoreFilter::AlwaysTrue => {
                            branch_true = true;
                        }
                        CompiledFirestoreFilter::AlwaysFalse => {}
                        CompiledFirestoreFilter::Filter(_) => {
                            has_non_trivial = true;
                        }
                    }
                }
                if branch_true {
                    always_false = true;
                } else if has_non_trivial {
                    return Err(CairnError::invalid_input(
                        "Firestore StructuredQuery does not support non-empty `$nor` filters",
                    ));
                }
                // Empty `$nor: []` (or all-false branches) is NOT(false) = true (no restriction).
            }
            other if other.starts_with('$') => {
                return Err(CairnError::invalid_input(format!(
                    "unsupported top-level Firestore filter operator `{other}`"
                )));
            }
            field_path => {
                if let Some(op_map) = val.as_object() {
                    let is_op_obj = !op_map.is_empty()
                        && op_map.keys().all(|k| {
                            matches!(
                                k.as_str(),
                                "$eq"
                                    | "$ne"
                                    | "$lt"
                                    | "$lte"
                                    | "$gt"
                                    | "$gte"
                                    | "$in"
                                    | "$nin"
                                    | "$contains"
                                    | "$containsAny"
                            )
                        });
                    if is_op_obj {
                        for (op, op_val) in op_map {
                            match build_field_filter(field_path, op, op_val)? {
                                CompiledFirestoreFilter::AlwaysTrue => {}
                                CompiledFirestoreFilter::AlwaysFalse => {
                                    always_false = true;
                                }
                                CompiledFirestoreFilter::Filter(f) => filters.push(f),
                            }
                        }
                        continue;
                    }
                }
                match build_field_filter(field_path, "$eq", val)? {
                    CompiledFirestoreFilter::AlwaysTrue => {}
                    CompiledFirestoreFilter::AlwaysFalse => {
                        always_false = true;
                    }
                    CompiledFirestoreFilter::Filter(f) => filters.push(f),
                }
            }
        }
    }

    if always_false {
        return Ok(CompiledFirestoreFilter::AlwaysFalse);
    }

    match filters.len() {
        0 => Ok(CompiledFirestoreFilter::AlwaysTrue),
        1 => Ok(filters.into_iter().next().map_or(
            CompiledFirestoreFilter::AlwaysTrue,
            CompiledFirestoreFilter::Filter,
        )),
        _ => Ok(CompiledFirestoreFilter::Filter(serde_json::json!({
            "compositeFilter": {
                "op": "AND",
                "filters": filters
            }
        }))),
    }
}

fn build_field_filter(
    field_path: &str,
    op: &str,
    val: &Value,
) -> CairnResult<CompiledFirestoreFilter> {
    if op == "$eq" && val.is_null() {
        return Ok(CompiledFirestoreFilter::Filter(serde_json::json!({
            "unaryFilter": {
                "op": "IS_NULL",
                "field": { "fieldPath": field_path }
            }
        })));
    }
    if op == "$ne" && val.is_null() {
        return Ok(CompiledFirestoreFilter::Filter(serde_json::json!({
            "unaryFilter": {
                "op": "IS_NOT_NULL",
                "field": { "fieldPath": field_path }
            }
        })));
    }

    if matches!(op, "$in" | "$nin" | "$containsAny") {
        let arr = val.as_array().ok_or_else(|| {
            CairnError::invalid_input(format!("Firestore `{op}` operator requires a JSON array"))
        })?;
        if arr.is_empty() {
            return Ok(if op == "$nin" {
                CompiledFirestoreFilter::AlwaysTrue
            } else {
                CompiledFirestoreFilter::AlwaysFalse
            });
        }
    }

    let firestore_op = match op {
        "$eq" => "EQUAL",
        "$ne" => "NOT_EQUAL",
        "$lt" => "LESS_THAN",
        "$lte" => "LESS_THAN_OR_EQUAL",
        "$gt" => "GREATER_THAN",
        "$gte" => "GREATER_THAN_OR_EQUAL",
        "$in" => "IN",
        "$nin" => "NOT_IN",
        "$contains" => "ARRAY_CONTAINS",
        "$containsAny" => "ARRAY_CONTAINS_ANY",
        other => {
            return Err(CairnError::invalid_input(format!(
                "unsupported Firestore filter operator `{other}`"
            )));
        }
    };

    let encoded_val = ext_json_to_firestore_value(val)?;
    Ok(CompiledFirestoreFilter::Filter(serde_json::json!({
        "fieldFilter": {
            "field": { "fieldPath": field_path },
            "op": firestore_op,
            "value": encoded_val
        }
    })))
}

/// Format Unix epoch milliseconds into an RFC 3339 UTC timestamp string (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
fn format_rfc3339_from_epoch_ms(epoch_ms: i64) -> CairnResult<String> {
    let secs = epoch_ms.div_euclid(1_000);
    let ms = epoch_ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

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

    if !(1..=9999).contains(&year) {
        return Err(CairnError::invalid_input(
            "timestamp year out of RFC 3339 range (0001..9999)",
        ));
    }

    if ms == 0 {
        Ok(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z"
        ))
    } else {
        Ok(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{ms:03}Z"
        ))
    }
}
