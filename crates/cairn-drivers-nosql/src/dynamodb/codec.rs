//! Pure-Rust DynamoDB AttributeValue JSON codec and smart `Query` vs `Scan` request builder.

use serde_json::{Map, Value};

use cairn_core::{CairnError, CairnResult, DocumentQuerySpec};

/// Cached DynamoDB table key schema entry (`HASH` partition key or `RANGE` sort key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamoKeyAttr {
    pub attribute_name: String,
    pub key_type: String,
}

/// Prepared DynamoDB JSON-RPC request (`DynamoDB_20120810.Query` or `DynamoDB_20120810.Scan`).
#[derive(Debug, Clone)]
pub struct DynamoFindRequest {
    pub target: &'static str,
    pub body: Map<String, Value>,
}

/// Maximum recursive nesting depth for DynamoDB `M`/`L` AttributeValue validation (matches AWS limit).
const MAX_DYNAMO_ATTR_DEPTH: usize = 32;

/// Validate that `s` is a well-formed DynamoDB numeric string (optional sign, digits, optional
/// decimal fraction, optional scientific exponent; no whitespace, no `NaN`/`Infinity`).
pub fn is_valid_dynamodb_number_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0usize;
    if matches!(bytes[i], b'-' | b'+') {
        i += 1;
        if i >= bytes.len() {
            return false;
        }
    }
    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        }
    }
    if !saw_digit {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'-' | b'+') {
            i += 1;
        }
        let mut saw_exp_digit = false;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_exp_digit = true;
            i += 1;
        }
        if !saw_exp_digit {
            return false;
        }
    }
    i == bytes.len()
}

/// Returns `true` if `val` is a valid DynamoDB typed `AttributeValue` object
/// (`{"S": "..."}`, `{"N": "..."}`, `{"BOOL": true}`, `{"NULL": true}`, `{"B": "..."}`,
/// `{"M": {...}}`, `{"L": [...]}`, `{"SS": [...]}`, `{"NS": [...]}`, `{"BS": [...]}`).
///
/// Validates recursively into `M` and `L` (bounded by `MAX_DYNAMO_ATTR_DEPTH`) and rejects
/// empty `SS`/`NS`/`BS` sets so plain JSON maps/lists are not misclassified as typed wire values.
pub fn is_typed_attribute_value(val: &Value) -> bool {
    is_typed_attribute_value_depth(val, 0)
}

fn is_typed_attribute_value_depth(val: &Value, depth: usize) -> bool {
    if depth > MAX_DYNAMO_ATTR_DEPTH {
        return false;
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.len() != 1 {
        return false;
    }
    let Some((k, v)) = obj.iter().next() else {
        return false;
    };
    match k.as_str() {
        "S" | "B" => v.is_string(),
        "N" => v.as_str().is_some_and(is_valid_dynamodb_number_str),
        "BOOL" | "NULL" => v.is_boolean(),
        "M" => v.as_object().is_some_and(|map| {
            map.values()
                .all(|child| is_typed_attribute_value_depth(child, depth + 1))
        }),
        "L" => v.as_array().is_some_and(|arr| {
            arr.iter()
                .all(|child| is_typed_attribute_value_depth(child, depth + 1))
        }),
        "SS" | "BS" => v
            .as_array()
            .is_some_and(|arr| !arr.is_empty() && arr.iter().all(Value::is_string)),
        "NS" => v.as_array().is_some_and(|arr| {
            !arr.is_empty()
                && arr
                    .iter()
                    .all(|item| item.as_str().is_some_and(is_valid_dynamodb_number_str))
        }),
        _ => false,
    }
}

/// Returns `true` if a non-empty top-level item map is already encoded in DynamoDB
/// AttributeValue JSON format.
pub fn is_typed_dynamodb_item(map: &Map<String, Value>) -> bool {
    !map.is_empty() && map.values().all(is_typed_attribute_value)
}

/// Decode a DynamoDB typed `AttributeValue` into clean JSON while preserving binary and set types.
pub fn decode_attribute_value(val: &Value) -> Value {
    let Some(obj) = val.as_object() else {
        return val.clone();
    };
    if obj.len() != 1 {
        return val.clone();
    }
    let Some((tag, inner)) = obj.iter().next() else {
        return Value::Null;
    };
    match tag.as_str() {
        "S" => inner.clone(),
        "N" => {
            if let Some(s) = inner.as_str() {
                // Guard against precision loss in IEEE-754 / JS JSON (> 15 chars): wrap high-precision
                // numbers in {"$number": "<raw>"} so they round-trip back to DynamoDB `N` instead of
                // being silently corrupted into `S` on write-back.
                if s.len() <= 15 {
                    if let Ok(i) = s.parse::<i64>() {
                        return Value::Number(serde_json::Number::from(i));
                    }
                    if let Ok(u) = s.parse::<u64>() {
                        return Value::Number(serde_json::Number::from(u));
                    }
                    if let Ok(f) = s.parse::<f64>() {
                        if let Some(num) = serde_json::Number::from_f64(f) {
                            return Value::Number(num);
                        }
                    }
                }
                let mut m = Map::new();
                m.insert("$number".to_string(), Value::String(s.to_string()));
                Value::Object(m)
            } else {
                inner.clone()
            }
        }
        "BOOL" => inner.clone(),
        "NULL" => Value::Null,
        "B" => {
            let mut m = Map::new();
            m.insert("$binary".to_string(), inner.clone());
            Value::Object(m)
        }
        "SS" => {
            let mut m = Map::new();
            m.insert("$stringSet".to_string(), inner.clone());
            Value::Object(m)
        }
        "NS" => {
            let mut m = Map::new();
            m.insert("$numberSet".to_string(), inner.clone());
            Value::Object(m)
        }
        "BS" => {
            let mut m = Map::new();
            m.insert("$binarySet".to_string(), inner.clone());
            Value::Object(m)
        }
        "L" => match inner.as_array() {
            Some(items) => Value::Array(items.iter().map(decode_attribute_value).collect()),
            None => inner.clone(),
        },
        "M" => match inner.as_object() {
            Some(map) => Value::Object(decode_dynamodb_item(map)),
            None => inner.clone(),
        },
        _ => val.clone(),
    }
}

/// Decode a DynamoDB wire item (`Map<String, AttributeValue>`) into a clean JSON object.
pub fn decode_dynamodb_item(item: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::with_capacity(item.len());
    for (k, v) in item {
        out.insert(k.clone(), decode_attribute_value(v));
    }
    out
}

/// Encode a plain JSON value (or cairn extended `$binary`/`$stringSet`/`$numberSet`/`$binarySet`
/// wrapper) into DynamoDB typed `AttributeValue` JSON.
pub fn encode_attribute_value(val: &Value) -> CairnResult<Value> {
    match val {
        Value::Null => {
            let mut m = Map::new();
            m.insert("NULL".to_string(), Value::Bool(true));
            Ok(Value::Object(m))
        }
        Value::Bool(b) => {
            let mut m = Map::new();
            m.insert("BOOL".to_string(), Value::Bool(*b));
            Ok(Value::Object(m))
        }
        Value::Number(n) => {
            let mut m = Map::new();
            m.insert("N".to_string(), Value::String(n.to_string()));
            Ok(Value::Object(m))
        }
        Value::String(s) => {
            let mut m = Map::new();
            m.insert("S".to_string(), Value::String(s.clone()));
            Ok(Value::Object(m))
        }
        Value::Array(items) => {
            let mut encoded = Vec::with_capacity(items.len());
            for item in items {
                encoded.push(encode_attribute_value(item)?);
            }
            let mut m = Map::new();
            m.insert("L".to_string(), Value::Array(encoded));
            Ok(Value::Object(m))
        }
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(raw_num) = map.get("$number") {
                    let num_str = match raw_num {
                        Value::String(s) if is_valid_dynamodb_number_str(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => {
                            return Err(CairnError::invalid_input(
                                "$number must be a valid finite decimal numeric string",
                            ));
                        }
                    };
                    let mut m = Map::new();
                    m.insert("N".to_string(), Value::String(num_str));
                    return Ok(Value::Object(m));
                }
                if let Some(Value::String(b64)) = map.get("$binary") {
                    let mut m = Map::new();
                    m.insert("B".to_string(), Value::String(b64.clone()));
                    return Ok(Value::Object(m));
                }
                if let Some(Value::Array(ss)) = map.get("$stringSet") {
                    if ss.is_empty() {
                        return Err(CairnError::invalid_input(
                            "DynamoDB $stringSet cannot be empty",
                        ));
                    }
                    let vals = ss
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .map(|s| Value::String(s.to_string()))
                                .ok_or_else(|| {
                                    CairnError::invalid_input(
                                        "$stringSet elements must be JSON strings",
                                    )
                                })
                        })
                        .collect::<CairnResult<Vec<_>>>()?;
                    let mut m = Map::new();
                    m.insert("SS".to_string(), Value::Array(vals));
                    return Ok(Value::Object(m));
                }
                if let Some(Value::Array(ns)) = map.get("$numberSet") {
                    if ns.is_empty() {
                        return Err(CairnError::invalid_input(
                            "DynamoDB $numberSet cannot be empty",
                        ));
                    }
                    let vals = ns
                        .iter()
                        .map(|v| match v {
                            Value::String(s) if is_valid_dynamodb_number_str(s) => {
                                Ok(Value::String(s.clone()))
                            }
                            Value::Number(n) => Ok(Value::String(n.to_string())),
                            _ => Err(CairnError::invalid_input(
                                "$numberSet elements must be valid numbers or numeric strings",
                            )),
                        })
                        .collect::<CairnResult<Vec<_>>>()?;
                    let mut m = Map::new();
                    m.insert("NS".to_string(), Value::Array(vals));
                    return Ok(Value::Object(m));
                }
                if let Some(Value::Array(bs)) = map.get("$binarySet") {
                    if bs.is_empty() {
                        return Err(CairnError::invalid_input(
                            "DynamoDB $binarySet cannot be empty",
                        ));
                    }
                    let vals = bs
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .map(|s| Value::String(s.to_string()))
                                .ok_or_else(|| {
                                    CairnError::invalid_input(
                                        "$binarySet elements must be base64 strings",
                                    )
                                })
                        })
                        .collect::<CairnResult<Vec<_>>>()?;
                    let mut m = Map::new();
                    m.insert("BS".to_string(), Value::Array(vals));
                    return Ok(Value::Object(m));
                }
            }
            let mut inner = Map::with_capacity(map.len());
            for (k, v) in map {
                inner.insert(k.clone(), encode_attribute_value(v)?);
            }
            let mut m = Map::new();
            m.insert("M".to_string(), Value::Object(inner));
            Ok(Value::Object(m))
        }
    }
}

/// Encode a JSON object into a DynamoDB wire item (`Map<String, AttributeValue>`).
/// If the caller already passed typed DynamoDB AttributeValue JSON, preserves it directly.
pub fn encode_dynamodb_item(raw: &Map<String, Value>) -> CairnResult<Map<String, Value>> {
    if raw.is_empty() {
        return Err(CairnError::invalid_input(
            "DynamoDB item cannot be an empty object",
        ));
    }
    if is_typed_dynamodb_item(raw) {
        return Ok(raw.clone());
    }
    let mut out = Map::with_capacity(raw.len());
    for (k, v) in raw {
        out.insert(k.clone(), encode_attribute_value(v)?);
    }
    Ok(out)
}

/// Parse a JSON document string into an encoded DynamoDB wire item.
pub fn parse_and_encode_dynamodb_item(doc_json: &str) -> CairnResult<Map<String, Value>> {
    let val: Value = serde_json::from_str(doc_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid DynamoDB item JSON: {e}")))?;
    let Some(obj) = val.as_object() else {
        return Err(CairnError::invalid_input(
            "DynamoDB item must be a JSON object",
        ));
    };
    encode_dynamodb_item(obj)
}

/// Build the DynamoDB `Key` map for `DeleteItem` from a filter JSON string and optional table key schema.
pub fn build_dynamodb_key_map(
    filter_json: &str,
    key_schema: &[DynamoKeyAttr],
) -> CairnResult<Map<String, Value>> {
    let val: Value = serde_json::from_str(filter_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid DynamoDB key filter JSON: {e}")))?;
    let Some(obj) = val.as_object() else {
        return Err(CairnError::invalid_input(
            "DynamoDB delete filter must be a JSON object containing the table primary key",
        ));
    };
    if obj.is_empty() {
        return Err(CairnError::invalid_input(
            "DynamoDB delete filter cannot be empty; specify the primary key attributes",
        ));
    }

    if key_schema.is_empty() {
        return encode_dynamodb_item(obj);
    }

    let mut key_subset = Map::with_capacity(key_schema.len());
    for key_attr in key_schema {
        let Some(v) = obj.get(&key_attr.attribute_name) else {
            return Err(CairnError::invalid_input(format!(
                "DynamoDB delete filter is missing required {} key attribute `{}`",
                key_attr.key_type, key_attr.attribute_name
            )));
        };
        key_subset.insert(key_attr.attribute_name.clone(), v.clone());
    }
    encode_dynamodb_item(&key_subset)
}

/// Build a DynamoDB `Query` (when `KeyConditionExpression` or table `HASH` key equality is provided)
/// or `Scan` request body from a `DocumentQuerySpec`.
pub fn build_dynamodb_find_request(
    table_name: &str,
    spec: &DocumentQuerySpec,
    key_schema: &[DynamoKeyAttr],
    exclusive_start_key: Option<&Value>,
    page_limit: Option<u64>,
) -> CairnResult<DynamoFindRequest> {
    let filter_trimmed = spec.filter_json.trim();
    let filter_obj: Map<String, Value> = if filter_trimmed.is_empty() || filter_trimmed == "{}" {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(filter_trimmed)
            .map_err(|e| CairnError::invalid_input(format!("invalid DynamoDB filter JSON: {e}")))?;
        match parsed {
            Value::Object(map) => map,
            _ => {
                return Err(CairnError::invalid_input(
                    "DynamoDB filter must be a JSON object",
                ));
            }
        }
    };

    let mut body = Map::new();
    body.insert(
        "TableName".to_string(),
        Value::String(table_name.to_string()),
    );

    if let Some(esk) = exclusive_start_key {
        body.insert("ExclusiveStartKey".to_string(), esk.clone());
    }

    let mut expr_names = Map::new();
    let mut expr_values = Map::new();
    let mut is_query = false;

    if filter_obj.contains_key("KeyConditionExpression") {
        // Explicit DynamoDB Query payload
        is_query = true;
        for key in [
            "KeyConditionExpression",
            "FilterExpression",
            "IndexName",
            "ScanIndexForward",
            "ConsistentRead",
        ] {
            if let Some(v) = filter_obj.get(key) {
                body.insert(key.to_string(), v.clone());
            }
        }
        if let Some(Value::Object(names)) = filter_obj.get("ExpressionAttributeNames") {
            expr_names.extend(names.clone());
        }
        if let Some(Value::Object(vals)) = filter_obj.get("ExpressionAttributeValues") {
            expr_values.extend(normalize_expr_attr_values(vals)?);
        }
    } else if filter_obj.contains_key("FilterExpression") {
        // Explicit DynamoDB Scan payload
        for key in ["FilterExpression", "IndexName", "ConsistentRead"] {
            if let Some(v) = filter_obj.get(key) {
                body.insert(key.to_string(), v.clone());
            }
        }
        if let Some(Value::Object(names)) = filter_obj.get("ExpressionAttributeNames") {
            expr_names.extend(names.clone());
        }
        if let Some(Value::Object(vals)) = filter_obj.get("ExpressionAttributeValues") {
            expr_values.extend(normalize_expr_attr_values(vals)?);
        }
    } else if !filter_obj.is_empty() {
        // Smart Query vs Scan: if the filter provides the table's HASH key (and optionally RANGE key),
        // route to DynamoDB `Query` instead of full-table `Scan`!
        let hash_key = key_schema
            .iter()
            .find(|k| k.key_type.eq_ignore_ascii_case("HASH"))
            .map(|k| k.attribute_name.as_str());
        let range_key = key_schema
            .iter()
            .find(|k| k.key_type.eq_ignore_ascii_case("RANGE"))
            .map(|k| k.attribute_name.as_str());

        let has_hash_eq = hash_key.is_some_and(|hk| filter_obj.contains_key(hk));
        let mut key_conds = Vec::new();
        let mut filter_conds = Vec::new();

        for (idx, (attr, raw_val)) in filter_obj.iter().enumerate() {
            let name_placeholder = format!("#k{idx}");
            let val_placeholder = format!(":v{idx}");

            let encoded = if is_typed_attribute_value(raw_val) {
                raw_val.clone()
            } else {
                encode_attribute_value(raw_val)?
            };
            expr_names.insert(name_placeholder.clone(), Value::String(attr.clone()));
            expr_values.insert(val_placeholder.clone(), encoded);

            let clause = format!("{name_placeholder} = {val_placeholder}");
            let is_pk_match = has_hash_eq
                && (hash_key == Some(attr.as_str()) || range_key == Some(attr.as_str()));
            if is_pk_match {
                key_conds.push(clause);
            } else {
                filter_conds.push(clause);
            }
        }

        if !key_conds.is_empty() {
            is_query = true;
            body.insert(
                "KeyConditionExpression".to_string(),
                Value::String(key_conds.join(" AND ")),
            );
        }
        if !filter_conds.is_empty() {
            body.insert(
                "FilterExpression".to_string(),
                Value::String(filter_conds.join(" AND ")),
            );
        }
    }

    // Only pass DynamoDB `Limit` when no `FilterExpression` is active: DynamoDB applies `Limit`
    // BEFORE `FilterExpression`, which starves filtered queries (returning empty pages even when
    // matching items exist). The caller's post-filter limit is enforced by `execute_find`.
    if let Some(lim) = page_limit.filter(|&n| n > 0) {
        if !body.contains_key("FilterExpression") {
            body.insert("Limit".to_string(), Value::Number(lim.into()));
        }
    }

    // Optional sort direction for Query (`{"scanIndexForward": false}` or `{"sk": -1}`)
    if is_query && !body.contains_key("ScanIndexForward") {
        if let Some(sort_raw) = spec
            .sort_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "{}")
        {
            if let Ok(Value::Object(sort_map)) = serde_json::from_str::<Value>(sort_raw) {
                if let Some(Value::Bool(fwd)) = sort_map
                    .get("scanIndexForward")
                    .or_else(|| sort_map.get("ScanIndexForward"))
                {
                    body.insert("ScanIndexForward".to_string(), Value::Bool(*fwd));
                } else if sort_map.values().any(|v| v.as_i64() == Some(-1)) {
                    body.insert("ScanIndexForward".to_string(), Value::Bool(false));
                }
            }
        }
    }

    // Optional projection (`{"id": 1, "name": 1}`, `["id", "name"]`, or `"id, name"`)
    if let Some(proj_raw) = spec
        .projection_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "{}" && *s != "[]")
    {
        let fields = parse_projection_fields(proj_raw)?;
        if !fields.is_empty() {
            let mut proj_parts = Vec::with_capacity(fields.len());
            let mut next_idx = 0usize;
            for field in fields {
                let placeholder = loop {
                    let cand = format!("#cairn_p{next_idx}");
                    next_idx += 1;
                    if !expr_names.contains_key(&cand) {
                        break cand;
                    }
                };
                expr_names.insert(placeholder.clone(), Value::String(field));
                proj_parts.push(placeholder);
            }
            body.insert(
                "ProjectionExpression".to_string(),
                Value::String(proj_parts.join(", ")),
            );
        }
    }

    if !expr_names.is_empty() {
        body.insert(
            "ExpressionAttributeNames".to_string(),
            Value::Object(expr_names),
        );
    }
    if !expr_values.is_empty() {
        body.insert(
            "ExpressionAttributeValues".to_string(),
            Value::Object(expr_values),
        );
    }

    Ok(DynamoFindRequest {
        target: if is_query {
            "DynamoDB_20120810.Query"
        } else {
            "DynamoDB_20120810.Scan"
        },
        body,
    })
}

fn normalize_expr_attr_values(vals: &Map<String, Value>) -> CairnResult<Map<String, Value>> {
    let mut out = Map::with_capacity(vals.len());
    for (k, v) in vals {
        if is_typed_attribute_value(v) {
            out.insert(k.clone(), v.clone());
        } else {
            out.insert(k.clone(), encode_attribute_value(v)?);
        }
    }
    Ok(out)
}

fn parse_projection_fields(proj_raw: &str) -> CairnResult<Vec<String>> {
    if let Ok(parsed) = serde_json::from_str::<Value>(proj_raw) {
        match parsed {
            Value::Object(map) => {
                let mut fields = Vec::new();
                for (k, v) in map {
                    let include = match v {
                        Value::Bool(b) => b,
                        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                        _ => true,
                    };
                    if include && !k.trim().is_empty() {
                        fields.push(k);
                    }
                }
                return Ok(fields);
            }
            Value::Array(arr) => {
                let fields: Vec<String> = arr
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::String(s) if !s.trim().is_empty() => Some(s),
                        _ => None,
                    })
                    .collect();
                return Ok(fields);
            }
            _ => {}
        }
    }
    let fields: Vec<String> = proj_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok(fields)
}
