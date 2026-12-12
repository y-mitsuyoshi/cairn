//! Streaming conversion from `rusqlite::Rows` into Apache Arrow `RecordBatch` chunks
//! spilled directly to a `0600` `ArrowPageHandle`.

use std::path::Path;
use std::sync::Arc;

use arrow_array::builder::{BinaryBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnSummary};
use rusqlite::types::{Value, ValueRef};
use rusqlite::Statement;

/// Number of rows accumulated per Arrow `RecordBatch` before spilling to disk.
pub const STREAM_BATCH_ROWS: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InferredKind {
    Int64,
    Float64,
    Binary,
    Utf8,
}

impl InferredKind {
    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Int64 => "Int64",
            Self::Float64 => "Float64",
            Self::Binary => "Binary",
            Self::Utf8 => "Utf8",
        }
    }
}

/// Infer column kind from SQLite's declared column type affinity (used for 0-row results or hints).
fn kind_from_decl_type(decl: Option<&str>) -> Option<InferredKind> {
    let upper = decl?.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }
    if upper.contains("INT") {
        Some(InferredKind::Int64)
    } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
        Some(InferredKind::Float64)
    } else if upper.contains("BLOB") || upper.contains("BINARY") || upper.contains("BYTEA") {
        Some(InferredKind::Binary)
    } else {
        Some(InferredKind::Utf8)
    }
}

/// Refine column kinds using actual values seen in the first buffered chunk so expressions
/// without declared types (`SELECT 9007199254740993, 3.14, X'CAFE'`) retain exact Arrow types
/// and mixed-affinity SQLite columns never lose precision or fail conversion.
fn infer_column_kinds(
    decl_types: &[Option<String>],
    first_chunk: &[Vec<Value>],
) -> Vec<InferredKind> {
    let col_count = decl_types.len();
    let mut kinds = Vec::with_capacity(col_count);

    for (col_idx, decl_type) in decl_types.iter().enumerate() {
        let mut saw_int = false;
        let mut saw_real = false;
        let mut saw_text = false;
        let mut saw_blob = false;

        for row in first_chunk {
            if let Some(val) = row.get(col_idx) {
                match val {
                    Value::Null => {}
                    Value::Integer(_) => saw_int = true,
                    Value::Real(_) => saw_real = true,
                    Value::Text(_) => saw_text = true,
                    Value::Blob(_) => saw_blob = true,
                }
            }
        }

        let kind = match (saw_int, saw_real, saw_text, saw_blob) {
            (false, false, false, false) => {
                // All nulls or empty result set: rely on declared type or default to Utf8.
                kind_from_decl_type(decl_type.as_deref()).unwrap_or(InferredKind::Utf8)
            }
            (true, false, false, false) => InferredKind::Int64,
            (false, true, false, false) => InferredKind::Float64,
            (false, false, false, true) => InferredKind::Binary,
            (true, true, false, false) => {
                // Keep exact integer precision as Utf8 if any integer exceeds IEEE-754 f64 exact range (2^53).
                let has_large_int = first_chunk.iter().any(|row| {
                    matches!(
                        row.get(col_idx),
                        Some(Value::Integer(v)) if v.unsigned_abs() > (1u64 << 53)
                    )
                });
                if has_large_int {
                    InferredKind::Utf8
                } else {
                    InferredKind::Float64
                }
            }
            _ => InferredKind::Utf8,
        };
        kinds.push(kind);
    }

    kinds
}

fn build_record_batch(
    schema: &Arc<Schema>,
    kinds: &[InferredKind],
    rows: &[Vec<Value>],
) -> CairnResult<RecordBatch> {
    let row_count = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            InferredKind::Int64 => {
                let mut builder = Int64Builder::with_capacity(row_count);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Integer(v)) => builder.append_value(*v),
                        Some(Value::Null) | None => builder.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "column {col_idx} contained non-integer SQLite value in Int64 column: {}",
                                value_type_label(other)
                            )));
                        }
                    }
                }
                Arc::new(builder.finish())
            }
            InferredKind::Float64 => {
                let mut builder = Float64Builder::with_capacity(row_count);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Real(v)) => builder.append_value(*v),
                        Some(Value::Integer(v)) => builder.append_value(*v as f64),
                        Some(Value::Null) | None => builder.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "column {col_idx} contained non-numeric SQLite value in Float64 column: {}",
                                value_type_label(other)
                            )));
                        }
                    }
                }
                Arc::new(builder.finish())
            }
            InferredKind::Binary => {
                let mut builder = BinaryBuilder::with_capacity(row_count, row_count * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Blob(bytes)) => builder.append_value(bytes),
                        Some(Value::Text(text)) => builder.append_value(text.as_bytes()),
                        Some(Value::Null) | None => builder.append_null(),
                        Some(Value::Integer(v)) => builder.append_value(v.to_string().as_bytes()),
                        Some(Value::Real(v)) => builder.append_value(v.to_string().as_bytes()),
                    }
                }
                Arc::new(builder.finish())
            }
            InferredKind::Utf8 => {
                let mut builder = StringBuilder::with_capacity(row_count, row_count * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Text(s)) => builder.append_value(s),
                        Some(Value::Integer(v)) => builder.append_value(v.to_string()),
                        Some(Value::Real(v)) => builder.append_value(v.to_string()),
                        Some(Value::Blob(bytes)) => {
                            builder.append_value(encode_hex(bytes));
                        }
                        Some(Value::Null) | None => builder.append_null(),
                    }
                }
                Arc::new(builder.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn value_type_label(val: &Value) -> &'static str {
    match val {
        Value::Null => "NULL",
        Value::Integer(_) => "INTEGER",
        Value::Real(_) => "REAL",
        Value::Text(_) => "TEXT",
        Value::Blob(_) => "BLOB",
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("0x");
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn read_row_values(row: &rusqlite::Row<'_>, col_count: usize) -> rusqlite::Result<Vec<Value>> {
    let mut vals = Vec::with_capacity(col_count);
    for idx in 0..col_count {
        let owned = match row.get_ref(idx)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(v) => Value::Integer(v),
            ValueRef::Real(v) => Value::Real(v),
            ValueRef::Text(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
            ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
        };
        vals.push(owned);
    }
    Ok(vals)
}

/// Stream all rows from a prepared SQLite statement into an `ArrowPageHandle` on disk.
pub fn stream_statement_to_arrow(
    stmt: &mut Statement<'_>,
    spill_dir: &Path,
) -> CairnResult<(ArrowPageHandle, Vec<ColumnSummary>)> {
    let col_count = stmt.column_count();
    let col_names: Vec<String> = (0..col_count)
        .map(|i| {
            stmt.column_name(i)
                .map(str::to_string)
                .unwrap_or_else(|_| format!("col_{i}"))
        })
        .collect();
    let decl_types: Vec<Option<String>> = stmt
        .columns()
        .map(|c| c.decl_type().map(str::to_string))
        .collect();

    let mut rows_cursor = stmt.query([]).map_err(map_sqlite_error)?;

    // Buffer first chunk to lock down exact Arrow schema without losing BigInt/Blob fidelity.
    let mut chunk: Vec<Vec<Value>> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
    while chunk.len() < STREAM_BATCH_ROWS {
        match rows_cursor.next().map_err(map_sqlite_error)? {
            Some(row) => chunk.push(read_row_values(row, col_count).map_err(map_sqlite_error)?),
            None => break,
        }
    }

    let kinds = infer_column_kinds(&decl_types, &chunk);
    let fields: Vec<Field> = col_names
        .iter()
        .zip(kinds.iter())
        .map(|(name, kind)| Field::new(name, kind.arrow_type(), true))
        .collect();
    let summaries: Vec<ColumnSummary> = col_names
        .iter()
        .zip(kinds.iter())
        .map(|(name, kind)| ColumnSummary {
            name: name.clone(),
            data_type: kind.display_name().to_string(),
            nullable: true,
        })
        .collect();

    let schema = Arc::new(Schema::new(fields));
    let mut writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;

    if !chunk.is_empty() {
        let batch = build_record_batch(&schema, &kinds, &chunk)?;
        writer.write_batch(&batch)?;
        chunk.clear();
    }

    // Stream remaining chunks with bounded memory usage.
    loop {
        while chunk.len() < STREAM_BATCH_ROWS {
            match rows_cursor.next().map_err(map_sqlite_error)? {
                Some(row) => {
                    chunk.push(read_row_values(row, col_count).map_err(map_sqlite_error)?);
                }
                None => break,
            }
        }
        if chunk.is_empty() {
            break;
        }
        let batch = build_record_batch(&schema, &kinds, &chunk)?;
        writer.write_batch(&batch)?;
        chunk.clear();
    }

    let handle = writer.finish()?;
    Ok((handle, summaries))
}

/// Map `rusqlite::Error` cleanly to `CairnError` (including query cancellation and read-only enforcement).
pub fn map_sqlite_error(err: rusqlite::Error) -> CairnError {
    if let rusqlite::Error::SqliteFailure(ffi_err, ref msg) = err {
        match ffi_err.code {
            rusqlite::ErrorCode::OperationInterrupted => return CairnError::Cancelled,
            rusqlite::ErrorCode::ReadOnly => {
                return CairnError::read_only_violation(
                    msg.as_deref()
                        .unwrap_or("SQLite database is opened in read-only mode"),
                );
            }
            _ => {}
        }
    }
    CairnError::protocol(err.to_string())
}
