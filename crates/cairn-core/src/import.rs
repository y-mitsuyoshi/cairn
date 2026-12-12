//! Pure-Rust streaming RFC 4180 CSV, JSON array, and NDJSON import parser with
//! delimiter auto-detection and column type inference (zero extra dependencies).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CairnError, CairnResult};

/// Supported input formats for transactional batch data import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    Csv,
    Json,
    Ndjson,
}

/// Column metadata inferred from sample rows during import preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportColumnInfo {
    pub name: String,
    pub inferred_type: String,
    pub sample_values: Vec<Option<String>>,
}

/// Lightweight preview returned to the Data Import Wizard before executing writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub detected_format: ImportFormat,
    pub delimiter: Option<char>,
    pub columns: Vec<ImportColumnInfo>,
    pub sample_rows: Vec<Vec<Option<String>>>,
    pub estimated_rows: usize,
    pub byte_size: usize,
}

/// Parsed tabular rows ready for batched SQL insertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRowBatch {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

/// Strip an optional UTF-8 BOM (`\u{FEFF}`) from the beginning of imported text.
fn strip_bom(input: &str) -> &str {
    input.strip_prefix('\u{FEFF}').unwrap_or(input)
}

/// Auto-detect whether `content` is JSON array, NDJSON, or CSV.
pub fn detect_import_format(content: &str) -> ImportFormat {
    let trimmed = strip_bom(content).trim_start();
    if trimmed.starts_with('[') {
        ImportFormat::Json
    } else if trimmed.starts_with('{') {
        ImportFormat::Ndjson
    } else {
        ImportFormat::Csv
    }
}

/// Auto-detect the most likely CSV delimiter (`,`, `\t`, `;`, `|`) from the first 5 logical records,
/// respecting RFC 4180 quoted multi-line fields.
pub fn detect_csv_delimiter(content: &str) -> char {
    let text = strip_bom(content);
    let sample_records = take_logical_csv_records(text, 5);
    if sample_records.is_empty() {
        return ',';
    }

    let candidates = [',', '\t', ';', '|'];
    let mut best_delim = ',';
    let mut best_score = 0usize;

    for delim in candidates {
        let counts: Vec<usize> = sample_records
            .iter()
            .map(|rec| count_unquoted_occurrences(rec, delim))
            .collect();
        let first = counts[0];
        if first == 0 {
            continue;
        }
        let consistent = counts.iter().all(|&c| c == first);
        let score = if consistent {
            first * 100 + 50
        } else {
            counts.iter().copied().min().unwrap_or(0) * 10 + first
        };
        if score > best_score {
            best_score = score;
            best_delim = delim;
        }
    }

    best_delim
}

fn take_logical_csv_records(text: &str, max_records: usize) -> Vec<String> {
    let mut records = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            current.push(ch);
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else {
                    in_quotes = false;
                }
            }
            continue;
        }

        if ch == '"' {
            in_quotes = true;
            current.push(ch);
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                records.push(trimmed.to_string());
                if records.len() >= max_records {
                    break;
                }
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }

    if records.len() < max_records {
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            records.push(trimmed.to_string());
        }
    }

    records
}

fn count_unquoted_occurrences(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                let _ = chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if !in_quotes && ch == delim {
            count += 1;
        }
    }
    count
}

/// Parse RFC 4180 CSV text into rows of optional cell strings (`None` for unquoted empty cells,
/// `Some("")` for explicitly quoted `""` cells).
fn parse_csv_records(content: &str, delimiter: char) -> CairnResult<Vec<Vec<Option<String>>>> {
    let text = strip_bom(content);
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut current_row: Vec<Option<String>> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut was_quoted = false;
    let mut field_started = false;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    let _ = chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }

        if ch == '"' && !field_started {
            in_quotes = true;
            was_quoted = true;
            field_started = true;
        } else if ch == delimiter {
            let cell = if field.is_empty() && !was_quoted {
                None
            } else {
                Some(std::mem::take(&mut field))
            };
            current_row.push(cell);
            was_quoted = false;
            field_started = false;
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            if field_started || !current_row.is_empty() {
                let cell = if field.is_empty() && !was_quoted {
                    None
                } else {
                    Some(std::mem::take(&mut field))
                };
                current_row.push(cell);
                rows.push(std::mem::take(&mut current_row));
            }
            was_quoted = false;
            field_started = false;
        } else {
            field.push(ch);
            field_started = true;
        }
    }

    if in_quotes {
        return Err(CairnError::invalid_input(
            "unterminated quoted field in CSV input",
        ));
    }

    if field_started || !current_row.is_empty() {
        let cell = if field.is_empty() && !was_quoted {
            None
        } else {
            Some(field)
        };
        current_row.push(cell);
        rows.push(current_row);
    }

    Ok(rows)
}

fn json_cell_to_opt_string(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(_) | Value::Object(_) => Some(val.to_string()),
    }
}

fn objects_to_row_batch(objects: &[serde_json::Map<String, Value>]) -> ImportRowBatch {
    let mut keys = BTreeSet::new();
    let mut has_id = false;
    for obj in objects {
        for k in obj.keys() {
            if k == "_id" {
                has_id = true;
                continue;
            }
            keys.insert(k.clone());
        }
    }

    let mut columns = Vec::with_capacity(keys.len() + usize::from(has_id));
    if has_id {
        columns.push("_id".to_string());
    }
    columns.extend(keys);

    let mut rows = Vec::with_capacity(objects.len());
    for obj in objects {
        let row = columns
            .iter()
            .map(|col| obj.get(col).and_then(json_cell_to_opt_string))
            .collect();
        rows.push(row);
    }

    ImportRowBatch { columns, rows }
}

/// Parse CSV, JSON array, or NDJSON text into a normalized `ImportRowBatch`.
pub fn parse_import_rows(
    content: &str,
    format: Option<ImportFormat>,
) -> CairnResult<ImportRowBatch> {
    let text = strip_bom(content);
    let effective = format.unwrap_or_else(|| detect_import_format(text));

    match effective {
        ImportFormat::Csv => {
            let delimiter = detect_csv_delimiter(text);
            let mut records = parse_csv_records(text, delimiter)?;
            if records.is_empty() {
                return Ok(ImportRowBatch {
                    columns: Vec::new(),
                    rows: Vec::new(),
                });
            }
            let header_row = records.remove(0);
            let columns: Vec<String> = header_row
                .into_iter()
                .enumerate()
                .map(|(idx, cell)| {
                    cell.map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("col_{idx}"))
                })
                .collect();
            let col_count = columns.len();
            let rows = records
                .into_iter()
                .map(|mut r| {
                    r.resize(col_count, None);
                    r
                })
                .collect();
            Ok(ImportRowBatch { columns, rows })
        }
        ImportFormat::Json => {
            let parsed: Value = serde_json::from_str(text.trim())
                .map_err(|e| CairnError::invalid_input(format!("invalid JSON import data: {e}")))?;
            let items = parsed.as_array().ok_or_else(|| {
                CairnError::invalid_input("JSON import payload must be a top-level JSON array")
            })?;
            let mut objects = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let obj = item.as_object().ok_or_else(|| {
                    CairnError::invalid_input(format!(
                        "JSON import element at index {idx} must be a JSON object"
                    ))
                })?;
                objects.push(obj.clone());
            }
            Ok(objects_to_row_batch(&objects))
        }
        ImportFormat::Ndjson => {
            let mut objects = Vec::new();
            for (line_no, raw_line) in text.lines().enumerate() {
                let trimmed = raw_line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                    CairnError::invalid_input(format!(
                        "invalid NDJSON at line {}: {e}",
                        line_no + 1
                    ))
                })?;
                let obj = parsed.as_object().ok_or_else(|| {
                    CairnError::invalid_input(format!(
                        "NDJSON line {} must be a JSON object",
                        line_no + 1
                    ))
                })?;
                objects.push(obj.clone());
            }
            Ok(objects_to_row_batch(&objects))
        }
    }
}

/// Parse JSON array, NDJSON, or CSV text into individual JSON object strings for MongoDB batch import.
pub fn parse_import_json_documents(
    content: &str,
    format: Option<ImportFormat>,
) -> CairnResult<Vec<String>> {
    let text = strip_bom(content);
    let effective = format.unwrap_or_else(|| detect_import_format(text));

    match effective {
        ImportFormat::Json => {
            let parsed: Value = serde_json::from_str(text.trim())
                .map_err(|e| CairnError::invalid_input(format!("invalid JSON import data: {e}")))?;
            let items = parsed.as_array().ok_or_else(|| {
                CairnError::invalid_input("JSON import payload must be a top-level JSON array")
            })?;
            let mut docs = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                if !item.is_object() {
                    return Err(CairnError::invalid_input(format!(
                        "JSON import element at index {idx} must be a JSON object"
                    )));
                }
                docs.push(serde_json::to_string(item)?);
            }
            Ok(docs)
        }
        ImportFormat::Ndjson => {
            let mut docs = Vec::new();
            for (line_no, raw_line) in text.lines().enumerate() {
                let trimmed = raw_line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                    CairnError::invalid_input(format!(
                        "invalid NDJSON at line {}: {e}",
                        line_no + 1
                    ))
                })?;
                if !parsed.is_object() {
                    return Err(CairnError::invalid_input(format!(
                        "NDJSON line {} must be a JSON object",
                        line_no + 1
                    )));
                }
                docs.push(serde_json::to_string(&parsed)?);
            }
            Ok(docs)
        }
        ImportFormat::Csv => {
            let batch = parse_import_rows(text, Some(ImportFormat::Csv))?;
            let mut docs = Vec::with_capacity(batch.rows.len());
            for row in batch.rows {
                let mut obj = serde_json::Map::with_capacity(batch.columns.len());
                for (col, cell) in batch.columns.iter().zip(row) {
                    let val = match cell {
                        None => Value::Null,
                        Some(s) => Value::String(s),
                    };
                    obj.insert(col.clone(), val);
                }
                docs.push(serde_json::to_string(&Value::Object(obj))?);
            }
            Ok(docs)
        }
    }
}

fn infer_column_type(samples: &[Option<String>]) -> &'static str {
    let mut saw_any = false;
    let mut all_int = true;
    let mut all_float = true;
    let mut all_bool = true;
    let mut all_json = true;

    for cell in samples {
        let Some(raw) = cell.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        saw_any = true;
        if raw.parse::<i64>().is_err() {
            all_int = false;
        }
        if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
            all_float = false;
        }
        if !raw.eq_ignore_ascii_case("true") && !raw.eq_ignore_ascii_case("false") {
            all_bool = false;
        }
        if !(raw.starts_with('{') || raw.starts_with('['))
            || serde_json::from_str::<Value>(raw).is_err()
        {
            all_json = false;
        }
    }

    if !saw_any {
        "null"
    } else if all_int {
        "integer"
    } else if all_float {
        "float"
    } else if all_bool {
        "boolean"
    } else if all_json {
        "json"
    } else {
        "text"
    }
}

/// Preview imported CSV, JSON array, or NDJSON text with delimiter detection, column type
/// inference, sample rows, and estimated row count.
pub fn preview_import_text(
    content: &str,
    format: Option<ImportFormat>,
    sample_rows: usize,
) -> CairnResult<ImportPreview> {
    let byte_size = content.len();
    let text = strip_bom(content);
    let detected_format = format.unwrap_or_else(|| detect_import_format(text));
    let delimiter = if detected_format == ImportFormat::Csv {
        Some(detect_csv_delimiter(text))
    } else {
        None
    };

    let batch = parse_import_rows(text, Some(detected_format))?;
    let estimated_rows = batch.rows.len();
    let preview_limit = sample_rows.clamp(1, 200);
    let sample_slice: Vec<Vec<Option<String>>> =
        batch.rows.into_iter().take(preview_limit).collect();

    let columns: Vec<ImportColumnInfo> = batch
        .columns
        .into_iter()
        .enumerate()
        .map(|(col_idx, name)| {
            let col_samples: Vec<Option<String>> = sample_slice
                .iter()
                .map(|r| r.get(col_idx).cloned().flatten())
                .collect();
            let inferred_type = infer_column_type(&col_samples).to_string();
            let sample_values = col_samples.into_iter().take(5).collect();
            ImportColumnInfo {
                name,
                inferred_type,
                sample_values,
            }
        })
        .collect();

    Ok(ImportPreview {
        detected_format,
        delimiter,
        columns,
        sample_rows: sample_slice,
        estimated_rows,
        byte_size,
    })
}
