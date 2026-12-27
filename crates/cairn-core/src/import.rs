//! Pure-Rust streaming RFC 4180 CSV, JSON array, and NDJSON import parser with
//! delimiter auto-detection, bounded-memory preview, column type inference,
//! and typed SQL literal formatting (zero extra dependencies).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::SqlDialect;
use crate::error::{CairnError, CairnResult};
use crate::lexer::format_sql_literal;

/// Maximum permitted raw import payload size (16 MiB) to protect desktop memory & IPC.
pub const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;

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
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Parsed tabular rows ready for batched SQL insertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRowBatch {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

fn validate_import_size(content: &str) -> CairnResult<()> {
    if content.len() > MAX_IMPORT_BYTES {
        return Err(CairnError::invalid_input(format!(
            "import payload exceeds maximum allowed size of {} MiB ({} bytes)",
            MAX_IMPORT_BYTES / (1024 * 1024),
            content.len()
        )));
    }
    Ok(())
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

struct CsvStreamResult {
    columns: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
    total_data_rows: usize,
    wide_row_count: usize,
    max_row_width: usize,
}

struct CsvStreamAcc {
    columns: Vec<String>,
    header_done: bool,
    rows: Vec<Vec<Option<String>>>,
    total_data_rows: usize,
    wide_row_count: usize,
    max_row_width: usize,
    max_data_rows: Option<usize>,
}

impl CsvStreamAcc {
    fn new(max_data_rows: Option<usize>) -> Self {
        Self {
            columns: Vec::new(),
            header_done: false,
            rows: Vec::new(),
            total_data_rows: 0,
            wide_row_count: 0,
            max_row_width: 0,
            max_data_rows,
        }
    }

    fn is_capturing(&self) -> bool {
        !self.header_done || self.max_data_rows.is_none_or(|cap| self.rows.len() < cap)
    }

    fn finish_row(&mut self, current_row: &mut Vec<Option<String>>, row_width: usize) {
        if !self.header_done {
            self.columns = std::mem::take(current_row)
                .into_iter()
                .enumerate()
                .map(|(idx, cell)| {
                    cell.map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("col_{idx}"))
                })
                .collect();
            self.header_done = true;
            return;
        }

        self.total_data_rows += 1;
        let col_count = self.columns.len();
        if row_width > col_count {
            self.wide_row_count += 1;
            if row_width > self.max_row_width {
                self.max_row_width = row_width;
            }
        }
        if self.max_data_rows.is_none_or(|cap| self.rows.len() < cap) {
            let mut row = std::mem::take(current_row);
            row.resize(col_count, None);
            self.rows.push(row);
        } else {
            current_row.clear();
        }
    }

    fn into_result(self) -> CsvStreamResult {
        CsvStreamResult {
            columns: self.columns,
            rows: self.rows,
            total_data_rows: self.total_data_rows,
            wide_row_count: self.wide_row_count,
            max_row_width: self.max_row_width,
        }
    }
}

/// Stream-parse RFC 4180 CSV text, optionally capping materialized data rows (`max_data_rows`)
/// while still counting total rows and detecting rows wider than the header in O(1) RAM.
fn parse_csv_streaming(
    content: &str,
    delimiter: char,
    max_data_rows: Option<usize>,
) -> CairnResult<CsvStreamResult> {
    let text = strip_bom(content);
    let mut acc = CsvStreamAcc::new(max_data_rows);
    let mut current_row: Vec<Option<String>> = Vec::new();
    let mut field = String::new();
    let mut field_count_in_row = 0usize;
    let mut in_quotes = false;
    let mut was_quoted = false;
    let mut field_started = false;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let capturing = acc.is_capturing();

        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    if capturing {
                        field.push('"');
                    }
                    let _ = chars.next();
                } else {
                    in_quotes = false;
                }
            } else if capturing {
                field.push(ch);
            }
            continue;
        }

        if ch == '"' && !field_started {
            in_quotes = true;
            was_quoted = true;
            field_started = true;
        } else if ch == delimiter {
            if capturing {
                let cell = if field.is_empty() && !was_quoted {
                    None
                } else {
                    Some(std::mem::take(&mut field))
                };
                current_row.push(cell);
            } else {
                field.clear();
            }
            field_count_in_row += 1;
            was_quoted = false;
            field_started = false;
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            if field_started || field_count_in_row > 0 {
                if capturing {
                    let cell = if field.is_empty() && !was_quoted {
                        None
                    } else {
                        Some(std::mem::take(&mut field))
                    };
                    current_row.push(cell);
                } else {
                    field.clear();
                }
                acc.finish_row(&mut current_row, field_count_in_row + 1);
            }
            field_count_in_row = 0;
            was_quoted = false;
            field_started = false;
        } else {
            if capturing {
                field.push(ch);
            }
            field_started = true;
        }
    }

    if in_quotes {
        return Err(CairnError::invalid_input(
            "unterminated quoted field in CSV input",
        ));
    }

    if field_started || field_count_in_row > 0 {
        if acc.is_capturing() {
            let cell = if field.is_empty() && !was_quoted {
                None
            } else {
                Some(field)
            };
            current_row.push(cell);
        }
        acc.finish_row(&mut current_row, field_count_in_row + 1);
    }

    Ok(acc.into_result())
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

/// Zero-allocation streaming validator ensuring a JSON slice is both syntactically valid JSON
/// and has a JSON object (`{...}`) at its root.
struct JsonObjectValidator;

impl<'de> serde::Deserialize<'de> for JsonObjectValidator {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ObjVisitor;
        impl<'de> serde::de::Visitor<'de> for ObjVisitor {
            type Value = JsonObjectValidator;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(JsonObjectValidator)
            }
        }
        deserializer.deserialize_map(ObjVisitor)
    }
}

fn validate_json_object_streaming(slice: &str, pos: usize, is_ndjson: bool) -> CairnResult<()> {
    if slice.starts_with('{') {
        serde_json::from_str::<JsonObjectValidator>(slice).map_err(|e| {
            if is_ndjson {
                CairnError::invalid_input(format!("invalid NDJSON at line {pos}: {e}"))
            } else {
                CairnError::invalid_input(format!(
                    "invalid JSON import element at index {pos}: {e}"
                ))
            }
        })?;
        return Ok(());
    }

    // Distinguish malformed JSON syntax from a valid non-object JSON value (number/array/string/etc.).
    serde_json::from_str::<serde::de::IgnoredAny>(slice).map_err(|e| {
        if is_ndjson {
            CairnError::invalid_input(format!("invalid NDJSON at line {pos}: {e}"))
        } else {
            CairnError::invalid_input(format!("invalid JSON import element at index {pos}: {e}"))
        }
    })?;

    if is_ndjson {
        Err(CairnError::invalid_input(format!(
            "NDJSON line {pos} must be a JSON object"
        )))
    } else {
        Err(CairnError::invalid_input(format!(
            "JSON import element at index {pos} must be a JSON object"
        )))
    }
}

/// Stream-scan a top-level JSON array, parsing only the first `max_sample` objects into memory
/// while validating every remaining element in O(1) RAM and counting total elements.
fn preview_json_array_streaming(
    text: &str,
    max_sample: usize,
) -> CairnResult<(Vec<serde_json::Map<String, Value>>, usize)> {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'[') {
        return Err(CairnError::invalid_input(
            "JSON import payload must be a top-level JSON array",
        ));
    }

    let len = bytes.len();
    let mut i = 1usize;
    while i < len && bytes[i].is_ascii_whitespace() {
        i += 1;
    }

    let mut sample_objects = Vec::new();
    let mut total_count = 0usize;

    if i < len && bytes[i] == b']' {
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i != len {
            return Err(CairnError::invalid_input(
                "invalid JSON import data: trailing tokens after top-level array",
            ));
        }
        return Ok((sample_objects, 0));
    }

    loop {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            return Err(CairnError::invalid_input(
                "invalid JSON import data: unterminated top-level array",
            ));
        }
        let elem_start = i;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;

        while i < len {
            let b = bytes[i];
            if in_string {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            match b {
                b'"' => {
                    in_string = true;
                    i += 1;
                }
                b'{' | b'[' => {
                    depth += 1;
                    i += 1;
                }
                b'}' => {
                    if depth == 0 {
                        return Err(CairnError::invalid_input(
                            "invalid JSON import data: unexpected `}`",
                        ));
                    }
                    depth -= 1;
                    i += 1;
                }
                b']' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    i += 1;
                }
                b',' if depth == 0 => break,
                _ => i += 1,
            }
        }

        if in_string || depth != 0 || i >= len {
            return Err(CairnError::invalid_input(
                "invalid JSON import data: unterminated JSON value or array",
            ));
        }

        let elem_slice = trimmed[elem_start..i].trim();
        if elem_slice.is_empty() {
            return Err(CairnError::invalid_input(
                "invalid JSON import data: empty array element",
            ));
        }

        if sample_objects.len() < max_sample {
            let parsed: Value = serde_json::from_str(elem_slice).map_err(|e| {
                CairnError::invalid_input(format!(
                    "invalid JSON import element at index {total_count}: {e}"
                ))
            })?;
            let Value::Object(obj) = parsed else {
                return Err(CairnError::invalid_input(format!(
                    "JSON import element at index {total_count} must be a JSON object"
                )));
            };
            sample_objects.push(obj);
        } else {
            validate_json_object_streaming(elem_slice, total_count, false)?;
        }
        total_count += 1;

        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        if bytes[i] == b']' {
            i += 1;
            break;
        }
    }

    while i < len && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i != len {
        return Err(CairnError::invalid_input(
            "invalid JSON import data: trailing tokens after top-level array",
        ));
    }

    Ok((sample_objects, total_count))
}

fn preview_ndjson_streaming(
    text: &str,
    max_sample: usize,
) -> CairnResult<(Vec<serde_json::Map<String, Value>>, usize)> {
    let mut sample_objects = Vec::new();
    let mut total_count = 0usize;

    for (line_no, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if sample_objects.len() < max_sample {
            let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                CairnError::invalid_input(format!("invalid NDJSON at line {}: {e}", line_no + 1))
            })?;
            let Value::Object(obj) = parsed else {
                return Err(CairnError::invalid_input(format!(
                    "NDJSON line {} must be a JSON object",
                    line_no + 1
                )));
            };
            sample_objects.push(obj);
        } else {
            validate_json_object_streaming(trimmed, line_no + 1, true)?;
        }
        total_count += 1;
    }

    Ok((sample_objects, total_count))
}

/// Parse CSV, JSON array, or NDJSON text into a normalized `ImportRowBatch`.
pub fn parse_import_rows(
    content: &str,
    format: Option<ImportFormat>,
) -> CairnResult<ImportRowBatch> {
    validate_import_size(content)?;
    let text = strip_bom(content);
    let effective = format.unwrap_or_else(|| detect_import_format(text));

    match effective {
        ImportFormat::Csv => {
            let delimiter = detect_csv_delimiter(text);
            let parsed = parse_csv_streaming(text, delimiter, None)?;
            Ok(ImportRowBatch {
                columns: parsed.columns,
                rows: parsed.rows,
            })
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
    validate_import_size(content)?;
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
/// inference, bounded-memory row sampling, row-count estimation, and structural warnings.
pub fn preview_import_text(
    content: &str,
    format: Option<ImportFormat>,
    sample_rows: usize,
) -> CairnResult<ImportPreview> {
    validate_import_size(content)?;
    let byte_size = content.len();
    let text = strip_bom(content);
    let detected_format = format.unwrap_or_else(|| detect_import_format(text));
    let preview_limit = sample_rows.clamp(1, 200);
    let mut warnings = Vec::new();

    let (delimiter, col_names, sample_slice, estimated_rows) = match detected_format {
        ImportFormat::Csv => {
            let delim = detect_csv_delimiter(text);
            let parsed = parse_csv_streaming(text, delim, Some(preview_limit))?;
            if parsed.wide_row_count > 0 {
                warnings.push(format!(
                    "{} CSV row(s) have more columns than the header (expected {}, max {}); extra values will be truncated.",
                    parsed.wide_row_count,
                    parsed.columns.len(),
                    parsed.max_row_width
                ));
            }
            (
                Some(delim),
                parsed.columns,
                parsed.rows,
                parsed.total_data_rows,
            )
        }
        ImportFormat::Json => {
            let (sample_objs, total_rows) = preview_json_array_streaming(text, preview_limit)?;
            let batch = objects_to_row_batch(&sample_objs);
            (None, batch.columns, batch.rows, total_rows)
        }
        ImportFormat::Ndjson => {
            let (sample_objs, total_rows) = preview_ndjson_streaming(text, preview_limit)?;
            let batch = objects_to_row_batch(&sample_objs);
            (None, batch.columns, batch.rows, total_rows)
        }
    };

    let columns: Vec<ImportColumnInfo> = col_names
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
        warnings,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetSqlType {
    Boolean,
    Integer,
    Decimal,
    Float,
    Other,
}

fn classify_target_sql_type(type_hint: &str) -> TargetSqlType {
    let upper = type_hint.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return TargetSqlType::Other;
    }
    let compact: String = upper.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact == "BIT" || compact.starts_with("TINYINT(1)") || compact.starts_with("BIT(1)") {
        return TargetSqlType::Boolean;
    }

    let stripped_sign = upper
        .strip_prefix("UNSIGNED ")
        .or_else(|| upper.strip_prefix("SIGNED "))
        .unwrap_or(&upper)
        .trim();
    let base = stripped_sign.split(['(', ' ']).next().unwrap_or("");

    match base {
        "BOOL" | "BOOLEAN" => TargetSqlType::Boolean,
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "MEDIUMINT" | "INT2" | "INT4"
        | "INT8" | "INT16" | "INT32" | "INT64" | "UINT8" | "UINT16" | "UINT32" | "UINT64"
        | "SERIAL" | "BIGSERIAL" | "SMALLSERIAL" | "YEAR" => TargetSqlType::Integer,
        "NUMERIC" | "DECIMAL" | "DEC" | "FIXED" | "BIGNUMERIC" => TargetSqlType::Decimal,
        "REAL" | "FLOAT" | "FLOAT4" | "FLOAT8" | "FLOAT32" | "FLOAT64" | "DOUBLE" | "MONEY" => {
            TargetSqlType::Float
        }
        _ => TargetSqlType::Other,
    }
}

fn is_canonical_decimal(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    if unsigned.is_empty() {
        return false;
    }
    if let Some((int_part, frac_part)) = unsigned.split_once('.') {
        !int_part.is_empty()
            && !frac_part.is_empty()
            && int_part.bytes().all(|b| b.is_ascii_digit())
            && frac_part.bytes().all(|b| b.is_ascii_digit())
    } else {
        unsigned.bytes().all(|b| b.is_ascii_digit())
    }
}

/// Format an optional cell value as a SQL literal using `target_type_hint` (either a schema
/// column `data_type` such as `INT64`/`NUMERIC(10,2)`/`TINYINT(1)`/`BOOL` or an inferred type
/// such as `integer`/`float`/`boolean`).
///
/// Emits unquoted numeric/boolean literals when the value parses strictly, maps empty string `""`
/// for numeric/boolean types to `NULL`, and falls back safely to `format_sql_literal` on strings
/// or unparseable inputs so SQL injection is impossible.
pub fn format_typed_sql_literal(
    value: Option<&str>,
    target_type_hint: Option<&str>,
    dialect: SqlDialect,
) -> String {
    let Some(raw) = value else {
        return "NULL".to_string();
    };
    let Some(hint) = target_type_hint.map(str::trim).filter(|s| !s.is_empty()) else {
        return format_sql_literal(Some(raw), dialect);
    };

    let category = classify_target_sql_type(hint);
    if category == TargetSqlType::Other {
        return format_sql_literal(Some(raw), dialect);
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "NULL".to_string();
    }

    match category {
        TargetSqlType::Boolean => {
            let parsed = match trimmed.to_ascii_lowercase().as_str() {
                "true" | "t" | "1" | "yes" => Some(true),
                "false" | "f" | "0" | "no" => Some(false),
                _ => None,
            };
            match parsed {
                Some(true) => {
                    if matches!(dialect, SqlDialect::Sqlite | SqlDialect::TSql) {
                        "1".to_string()
                    } else {
                        "TRUE".to_string()
                    }
                }
                Some(false) => {
                    if matches!(dialect, SqlDialect::Sqlite | SqlDialect::TSql) {
                        "0".to_string()
                    } else {
                        "FALSE".to_string()
                    }
                }
                None => format_sql_literal(Some(raw), dialect),
            }
        }
        TargetSqlType::Integer => match trimmed.parse::<i128>() {
            Ok(n) => n.to_string(),
            Err(_) => format_sql_literal(Some(raw), dialect),
        },
        TargetSqlType::Decimal => {
            if is_canonical_decimal(trimmed) {
                trimmed.strip_prefix('+').unwrap_or(trimmed).to_string()
            } else if let Some(v) = trimmed.parse::<f64>().ok().filter(|v| v.is_finite()) {
                v.to_string()
            } else {
                format_sql_literal(Some(raw), dialect)
            }
        }
        TargetSqlType::Float => {
            if let Some(v) = trimmed.parse::<f64>().ok().filter(|v| v.is_finite()) {
                v.to_string()
            } else {
                format_sql_literal(Some(raw), dialect)
            }
        }
        TargetSqlType::Other => format_sql_literal(Some(raw), dialect),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_json_array_validates_rows_beyond_sample_cap() {
        // Malformed JSON element beyond sample cap (sample_rows = 2)
        let bad_syntax = r#"[{"id":1},{"id":2},{"id":3},{not_valid_json}]"#;
        let err = preview_import_text(bad_syntax, Some(ImportFormat::Json), 2).unwrap_err();
        assert!(matches!(err, CairnError::InvalidInput(_)));
        assert!(
            err.to_string().contains("index 3"),
            "expected index 3 error, got: {err}"
        );

        // Non-object JSON element beyond sample cap
        let non_object = r#"[{"id":1},{"id":2},42]"#;
        let err = preview_import_text(non_object, Some(ImportFormat::Json), 2).unwrap_err();
        assert!(matches!(err, CairnError::InvalidInput(_)));
        assert!(
            err.to_string().contains("index 2") && err.to_string().contains("JSON object"),
            "expected index 2 non-object error, got: {err}"
        );

        // Valid JSON array with more rows than sample cap still bounds sample_rows cleanly
        let valid = r#"[{"id":1},{"id":2},{"id":3},{"id":4}]"#;
        let preview = preview_import_text(valid, Some(ImportFormat::Json), 2).unwrap();
        assert_eq!(preview.sample_rows.len(), 2);
        assert_eq!(preview.estimated_rows, 4);
    }

    #[test]
    fn preview_ndjson_validates_lines_beyond_sample_cap() {
        let bad_syntax = "{\"id\":1}\n{\"id\":2}\nnot-json-at-all\n";
        let err = preview_import_text(bad_syntax, Some(ImportFormat::Ndjson), 1).unwrap_err();
        assert!(matches!(err, CairnError::InvalidInput(_)));
        assert!(
            err.to_string().contains("line 3"),
            "expected line 3 error, got: {err}"
        );

        let non_object = "{\"id\":1}\n{\"id\":2}\n[1, 2, 3]\n";
        let err = preview_import_text(non_object, Some(ImportFormat::Ndjson), 1).unwrap_err();
        assert!(matches!(err, CairnError::InvalidInput(_)));
        assert!(
            err.to_string().contains("line 3") && err.to_string().contains("JSON object"),
            "expected line 3 non-object error, got: {err}"
        );

        let valid = "{\"id\":1}\n{\"id\":2}\n{\"id\":3}\n";
        let preview = preview_import_text(valid, Some(ImportFormat::Ndjson), 1).unwrap();
        assert_eq!(preview.sample_rows.len(), 1);
        assert_eq!(preview.estimated_rows, 3);
    }
}
