//! Streaming conversion from `rusqlite::Rows` into Apache Arrow `RecordBatch` chunks
//! spilled directly to a `0600` `ArrowPageHandle`.

use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arrow_array::builder::{BinaryBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{Array, ArrayRef, BinaryArray, Float64Array, Int64Array, RecordBatch};
use arrow_ipc::reader::FileReader;
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{
    ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnSummary,
    ProgressiveArrowHandle, ProgressiveExecutionOutcome, RelationalExecutionOutcome,
};
use rusqlite::types::{Value, ValueRef};
use rusqlite::Statement;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Number of rows accumulated per Arrow `RecordBatch` before spilling to disk.
pub const STREAM_BATCH_ROWS: usize = 4_096;

/// Approximate payload byte budget per Arrow `RecordBatch` so BLOB/wide-TEXT tables
/// flush early with bounded memory instead of waiting for `STREAM_BATCH_ROWS`.
pub const STREAM_BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Row cap for synchronous Segment 0 before switching to background progressive streaming.
/// Queries with `<= 16,384` rows (and `<= 8 MiB`, `< 50 ms`) complete synchronously in one file
/// with zero streaming UI flicker, while 100k–10M+ row scans return Page 0 in ~10–50 ms.
pub const PROGRESSIVE_SYNC_GRACE_ROWS: usize = 16_384;

/// Wall-time budget for Segment 0 before handing off to background streaming (once at least
/// one viewport batch has been buffered).
pub const PROGRESSIVE_SYNC_GRACE_DURATION: Duration = Duration::from_millis(50);

/// Row cap per finalized background segment during progressive streaming (16 × 4,096 rows).
pub const PROGRESSIVE_SEGMENT_ROWS: usize = 65_536;

/// Approximate payload byte cap per finalized background segment during progressive streaming.
pub const PROGRESSIVE_SEGMENT_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Maximum wall time before publishing an accumulated background segment so UI row counts
/// update smoothly during slow queries or wide rows.
pub const PROGRESSIVE_SEGMENT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

fn estimate_sqlite_row_bytes(row: &[Value]) -> usize {
    let mut total = 32usize.saturating_add(row.len().saturating_mul(16));
    for v in row {
        match v {
            Value::Text(s) => total = total.saturating_add(s.len()),
            Value::Blob(b) => total = total.saturating_add(b.len()),
            Value::Integer(_) | Value::Real(_) | Value::Null => {}
        }
    }
    total
}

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
                let data_cap: usize = rows
                    .iter()
                    .map(|row| match row.get(col_idx) {
                        Some(Value::Blob(bytes)) => bytes.len(),
                        Some(Value::Text(text)) => text.len(),
                        Some(Value::Integer(_) | Value::Real(_)) => 24,
                        Some(Value::Null) | None => 0,
                    })
                    .sum();
                let mut builder = BinaryBuilder::with_capacity(row_count, data_cap);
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
                let data_cap: usize = rows
                    .iter()
                    .map(|row| match row.get(col_idx) {
                        Some(Value::Text(s)) => s.len(),
                        Some(Value::Blob(bytes)) => 2 + bytes.len() * 2,
                        Some(Value::Integer(_) | Value::Real(_)) => 24,
                        Some(Value::Null) | None => 0,
                    })
                    .sum();
                let mut builder = StringBuilder::with_capacity(row_count, data_cap);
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

fn detect_incompatible_columns(kinds: &[InferredKind], rows: &[Vec<Value>]) -> Vec<usize> {
    let mut incompatible = Vec::new();
    for (col_idx, &kind) in kinds.iter().enumerate() {
        let needs_promote = match kind {
            InferredKind::Utf8 => false,
            InferredKind::Int64 => rows.iter().any(|row| {
                matches!(
                    row.get(col_idx),
                    Some(Value::Real(_) | Value::Text(_) | Value::Blob(_))
                )
            }),
            InferredKind::Float64 => rows.iter().any(|row| match row.get(col_idx) {
                Some(Value::Text(_) | Value::Blob(_)) => true,
                Some(Value::Integer(v)) => v.unsigned_abs() > (1u64 << 53),
                _ => false,
            }),
            InferredKind::Binary => rows.iter().any(|row| {
                matches!(
                    row.get(col_idx),
                    Some(Value::Text(_) | Value::Integer(_) | Value::Real(_))
                )
            }),
        };
        if needs_promote {
            incompatible.push(col_idx);
        }
    }
    incompatible
}

fn widen_batch_columns(
    batch: &RecordBatch,
    new_schema: &Arc<Schema>,
    old_kinds: &[InferredKind],
    new_kinds: &[InferredKind],
) -> CairnResult<RecordBatch> {
    let row_count = batch.num_rows();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(new_kinds.len());

    for (col_idx, (&old_k, &new_k)) in old_kinds.iter().zip(new_kinds.iter()).enumerate() {
        if old_k == new_k {
            arrays.push(Arc::clone(batch.column(col_idx)));
            continue;
        }
        let col = batch.column(col_idx);
        let mut builder = StringBuilder::with_capacity(row_count, row_count * 16);
        match old_k {
            InferredKind::Int64 => {
                let arr = col
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .ok_or_else(|| CairnError::internal("expected Int64Array during widening"))?;
                for r in 0..row_count {
                    if arr.is_null(r) {
                        builder.append_null();
                    } else {
                        builder.append_value(arr.value(r).to_string());
                    }
                }
            }
            InferredKind::Float64 => {
                let arr = col
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .ok_or_else(|| CairnError::internal("expected Float64Array during widening"))?;
                for r in 0..row_count {
                    if arr.is_null(r) {
                        builder.append_null();
                    } else {
                        builder.append_value(arr.value(r).to_string());
                    }
                }
            }
            InferredKind::Binary => {
                let arr = col
                    .as_any()
                    .downcast_ref::<BinaryArray>()
                    .ok_or_else(|| CairnError::internal("expected BinaryArray during widening"))?;
                for r in 0..row_count {
                    if arr.is_null(r) {
                        builder.append_null();
                    } else {
                        builder.append_value(encode_hex(arr.value(r)));
                    }
                }
            }
            InferredKind::Utf8 => {
                arrays.push(Arc::clone(col));
                continue;
            }
        }
        arrays.push(Arc::new(builder.finish()));
    }

    Ok(RecordBatch::try_new(Arc::clone(new_schema), arrays)?)
}

fn build_schema_and_summaries(
    col_names: &[String],
    kinds: &[InferredKind],
) -> (Arc<Schema>, Vec<ColumnSummary>) {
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
    (Arc::new(Schema::new(fields)), summaries)
}

/// Stream all rows from a prepared SQLite statement into an `ArrowPageHandle` on disk.
pub fn stream_statement_to_arrow(
    stmt: &mut Statement<'_>,
    spill_dir: &Path,
) -> CairnResult<(ArrowPageHandle, Vec<ColumnSummary>)> {
    stream_statement_to_arrow_cancellable(stmt, spill_dir, &CancellationToken::new())
}

/// Stream all rows from a prepared SQLite statement into an `ArrowPageHandle` on disk,
/// checking `cancel` between batches and gracefully widening mixed-affinity columns to `Utf8`.
pub fn stream_statement_to_arrow_cancellable(
    stmt: &mut Statement<'_>,
    spill_dir: &Path,
    cancel: &CancellationToken,
) -> CairnResult<(ArrowPageHandle, Vec<ColumnSummary>)> {
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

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

    // Buffer first chunk to lock down exact Arrow schema without losing BigInt/Blob fidelity,
    // bounded by both row count and `STREAM_BATCH_MAX_BYTES` so BLOB tables stay lean.
    let mut chunk: Vec<Vec<Value>> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
    let mut chunk_bytes: usize = 0;
    while chunk.len() < STREAM_BATCH_ROWS && chunk_bytes < STREAM_BATCH_MAX_BYTES {
        if (chunk.len() & 0xff) == 0 && cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        match rows_cursor.next().map_err(map_sqlite_error)? {
            Some(row) => {
                let vals = read_row_values(row, col_count).map_err(map_sqlite_error)?;
                chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
                chunk.push(vals);
            }
            None => break,
        }
    }

    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let mut kinds = infer_column_kinds(&decl_types, &chunk);
    let (mut schema, mut summaries) = build_schema_and_summaries(&col_names, &kinds);
    let mut writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;

    if !chunk.is_empty() {
        let batch = build_record_batch(&schema, &kinds, &chunk)?;
        writer.write_batch(&batch)?;
        chunk.clear();
        chunk_bytes = 0;
    }

    // Stream remaining chunks with bounded memory usage and automatic mixed-affinity widening.
    loop {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        while chunk.len() < STREAM_BATCH_ROWS && chunk_bytes < STREAM_BATCH_MAX_BYTES {
            if (chunk.len() & 0xff) == 0 && cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            match rows_cursor.next().map_err(map_sqlite_error)? {
                Some(row) => {
                    let vals = read_row_values(row, col_count).map_err(map_sqlite_error)?;
                    chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
                    chunk.push(vals);
                }
                None => break,
            }
        }
        if chunk.is_empty() {
            break;
        }
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let incompatible = detect_incompatible_columns(&kinds, &chunk);
        if !incompatible.is_empty() {
            let old_kinds = kinds.clone();
            for col_idx in incompatible {
                kinds[col_idx] = InferredKind::Utf8;
            }
            let (new_schema, new_summaries) = build_schema_and_summaries(&col_names, &kinds);
            let old_handle = writer.finish()?;
            let mut new_writer = ArrowPageWriter::create(spill_dir, Arc::clone(&new_schema))?;

            if old_handle.total_rows > 0 {
                let old_file = File::open(&old_handle.file_path)?;
                let reader = FileReader::try_new(old_file, None)?;
                for batch_res in reader {
                    if cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let old_batch = batch_res?;
                    let widened = widen_batch_columns(&old_batch, &new_schema, &old_kinds, &kinds)?;
                    new_writer.write_batch(&widened)?;
                }
            }
            drop(old_handle);

            schema = new_schema;
            summaries = new_summaries;
            writer = new_writer;
        }

        let batch = build_record_batch(&schema, &kinds, &chunk)?;
        writer.write_batch(&batch)?;
        chunk.clear();
        chunk_bytes = 0;
    }

    let handle = writer.finish()?;
    Ok((handle, summaries))
}

/// Stream a prepared SQLite statement progressively:
/// - Segment 0 (`<= STREAM_BATCH_ROWS` / `<= STREAM_BATCH_MAX_BYTES`) is finalized immediately
///   and sent over `first_tx` so Page 0 renders in milliseconds even on 10M+ row queries.
/// - Queries that fit within Segment 0 return `ProgressiveExecutionOutcome::Complete` with zero
///   background overhead.
/// - Larger queries return `ProgressiveExecutionOutcome::Streaming` and keep spilling subsequent
///   `0600` segments inside this blocking task until EOF, cancellation, or error.
pub fn stream_statement_progressive(
    stmt: &mut Statement<'_>,
    spill_dir: &Path,
    cancel: &CancellationToken,
    started: Instant,
    active_stream: &Arc<Mutex<Option<Arc<ProgressiveArrowHandle>>>>,
    first_tx: oneshot::Sender<CairnResult<ProgressiveExecutionOutcome>>,
) {
    if cancel.is_cancelled() {
        let _ = first_tx.send(Err(CairnError::Cancelled));
        return;
    }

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

    let mut rows_cursor = match stmt.query([]).map_err(map_sqlite_error) {
        Ok(c) => c,
        Err(e) => {
            let _ = first_tx.send(Err(e));
            return;
        }
    };

    // Buffer Segment 0 up to STREAM_BATCH_ROWS or STREAM_BATCH_MAX_BYTES.
    let mut chunk: Vec<Vec<Value>> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
    let mut chunk_bytes: usize = 0;
    let mut hit_eof = false;
    while chunk.len() < STREAM_BATCH_ROWS && chunk_bytes < STREAM_BATCH_MAX_BYTES {
        if (chunk.len() & 0xff) == 0 && cancel.is_cancelled() {
            let _ = first_tx.send(Err(CairnError::Cancelled));
            return;
        }
        match rows_cursor.next().map_err(map_sqlite_error) {
            Ok(Some(row)) => match read_row_values(row, col_count).map_err(map_sqlite_error) {
                Ok(vals) => {
                    chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
                    chunk.push(vals);
                }
                Err(e) => {
                    let _ = first_tx.send(Err(e));
                    return;
                }
            },
            Ok(None) => {
                hit_eof = true;
                break;
            }
            Err(e) => {
                let _ = first_tx.send(Err(e));
                return;
            }
        }
    }

    if cancel.is_cancelled() {
        let _ = first_tx.send(Err(CairnError::Cancelled));
        return;
    }

    // Peek one row beyond Segment 0 so queries of <= 4,096 rows avoid spawning progressive mode.
    let mut peeked_row: Option<Vec<Value>> = None;
    if !hit_eof {
        match rows_cursor.next().map_err(map_sqlite_error) {
            Ok(Some(row)) => match read_row_values(row, col_count).map_err(map_sqlite_error) {
                Ok(vals) => peeked_row = Some(vals),
                Err(e) => {
                    let _ = first_tx.send(Err(e));
                    return;
                }
            },
            Ok(None) => hit_eof = true,
            Err(e) => {
                let _ = first_tx.send(Err(e));
                return;
            }
        }
    }

    // Write initial batch(es) into Segment 0 up to the sync grace budget (`<= 16,384` rows,
    // `<= 8 MiB` payload, and `< 50 ms`) so small/medium queries complete synchronously with zero
    // streaming UI flicker, while large or slow queries return Page 0 immediately.
    let mut kinds = infer_column_kinds(&decl_types, &chunk);
    let (mut schema, summaries) = build_schema_and_summaries(&col_names, &kinds);
    let mut seg0_writer = match ArrowPageWriter::create(spill_dir, Arc::clone(&schema)) {
        Ok(w) => w,
        Err(e) => {
            let _ = first_tx.send(Err(e));
            return;
        }
    };
    let mut seg0_rows: usize = 0;
    let mut seg0_bytes: usize = 0;

    if !chunk.is_empty() {
        let batch = match build_record_batch(&schema, &kinds, &chunk) {
            Ok(b) => b,
            Err(e) => {
                let _ = first_tx.send(Err(e));
                return;
            }
        };
        if let Err(e) = seg0_writer.write_batch(&batch) {
            let _ = first_tx.send(Err(e));
            return;
        }
        seg0_rows = seg0_rows.saturating_add(batch.num_rows());
        seg0_bytes = seg0_bytes.saturating_add(chunk_bytes);
        chunk.clear();
        chunk_bytes = 0;
    }

    let mut deferred_chunk: Option<Vec<Vec<Value>>> = None;
    let mut deferred_chunk_bytes: usize = 0;
    while !hit_eof
        && seg0_rows < PROGRESSIVE_SYNC_GRACE_ROWS
        && seg0_bytes < STREAM_BATCH_MAX_BYTES
        && started.elapsed() < PROGRESSIVE_SYNC_GRACE_DURATION
    {
        if cancel.is_cancelled() {
            let _ = first_tx.send(Err(CairnError::Cancelled));
            return;
        }
        if let Some(vals) = peeked_row.take() {
            chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
            chunk.push(vals);
        }
        while chunk.len() < STREAM_BATCH_ROWS && chunk_bytes < STREAM_BATCH_MAX_BYTES {
            if (chunk.len() & 0xff) == 0 && cancel.is_cancelled() {
                let _ = first_tx.send(Err(CairnError::Cancelled));
                return;
            }
            match rows_cursor.next().map_err(map_sqlite_error) {
                Ok(Some(row)) => match read_row_values(row, col_count).map_err(map_sqlite_error) {
                    Ok(vals) => {
                        chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
                        chunk.push(vals);
                    }
                    Err(e) => {
                        let _ = first_tx.send(Err(e));
                        return;
                    }
                },
                Ok(None) => {
                    hit_eof = true;
                    break;
                }
                Err(e) => {
                    let _ = first_tx.send(Err(e));
                    return;
                }
            }
        }
        if chunk.is_empty() {
            hit_eof = true;
            break;
        }
        // If this batch requires mixed-affinity widening, finalize Segment 0 as-is and let
        // progressive mode publish the widened batch as Segment 1 cleanly without rewriting.
        if !detect_incompatible_columns(&kinds, &chunk).is_empty() {
            deferred_chunk_bytes = chunk_bytes;
            deferred_chunk = Some(std::mem::take(&mut chunk));
            chunk_bytes = 0;
            hit_eof = false;
            break;
        }
        let batch = match build_record_batch(&schema, &kinds, &chunk) {
            Ok(b) => b,
            Err(e) => {
                let _ = first_tx.send(Err(e));
                return;
            }
        };
        if let Err(e) = seg0_writer.write_batch(&batch) {
            let _ = first_tx.send(Err(e));
            return;
        }
        seg0_rows = seg0_rows.saturating_add(batch.num_rows());
        seg0_bytes = seg0_bytes.saturating_add(chunk_bytes);
        chunk.clear();
        chunk_bytes = 0;

        if !hit_eof
            && (seg0_rows >= PROGRESSIVE_SYNC_GRACE_ROWS
                || seg0_bytes >= STREAM_BATCH_MAX_BYTES
                || started.elapsed() >= PROGRESSIVE_SYNC_GRACE_DURATION)
        {
            // Peek one row to check whether we actually hit exact EOF right at the boundary.
            match rows_cursor.next().map_err(map_sqlite_error) {
                Ok(Some(row)) => match read_row_values(row, col_count).map_err(map_sqlite_error) {
                    Ok(vals) => peeked_row = Some(vals),
                    Err(e) => {
                        let _ = first_tx.send(Err(e));
                        return;
                    }
                },
                Ok(None) => hit_eof = true,
                Err(e) => {
                    let _ = first_tx.send(Err(e));
                    return;
                }
            }
        }
    }

    let seg0 = match seg0_writer.finish() {
        Ok(h) => h,
        Err(e) => {
            let _ = first_tx.send(Err(e));
            return;
        }
    };

    let first_page_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if hit_eof && deferred_chunk.is_none() && peeked_row.is_none() {
        let _ = first_tx.send(Ok(ProgressiveExecutionOutcome::Complete(
            RelationalExecutionOutcome::ResultSet {
                handle: seg0,
                columns: summaries,
                elapsed_ms: first_page_ms,
            },
        )));
        return;
    }

    let prog = ProgressiveArrowHandle::from_first_segment(seg0, cancel.clone(), started, false);
    if let Ok(mut slot) = active_stream.lock() {
        *slot = Some(Arc::clone(&prog));
    }

    // Deliver Segment 0 immediately so the UI renders Page 0 in milliseconds.
    if first_tx
        .send(Ok(ProgressiveExecutionOutcome::Streaming {
            handle: Arc::clone(&prog),
            columns: summaries,
            first_page_ms,
        }))
        .is_err()
    {
        prog.cancel();
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        prog.mark_failed("Query cancelled".to_string(), elapsed);
        clear_active_stream_if_matching(active_stream, prog.session_id);
        return;
    }

    // Continue spilling remaining rows into finalized background segments until EOF or cancel.
    let tail_res: CairnResult<()> = (|| {
        let mut seg_writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;
        let mut seg_rows: usize = 0;
        let mut seg_bytes: usize = 0;
        let mut seg_started = Instant::now();

        if let Some(prev_chunk) = deferred_chunk.take() {
            chunk = prev_chunk;
            chunk_bytes = deferred_chunk_bytes;
        } else if let Some(vals) = peeked_row.take() {
            chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
            chunk.push(vals);
        }

        let mut stream_eof = false;
        loop {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }

            while chunk.len() < STREAM_BATCH_ROWS && chunk_bytes < STREAM_BATCH_MAX_BYTES {
                if (chunk.len() & 0xff) == 0 && cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                match rows_cursor.next().map_err(map_sqlite_error)? {
                    Some(row) => {
                        let vals = read_row_values(row, col_count).map_err(map_sqlite_error)?;
                        chunk_bytes = chunk_bytes.saturating_add(estimate_sqlite_row_bytes(&vals));
                        chunk.push(vals);
                    }
                    None => {
                        stream_eof = true;
                        break;
                    }
                }
            }

            if !chunk.is_empty() {
                if cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }

                // If a later chunk introduces mixed-affinity values, publish any pending rows in the
                // current segment first, widen `kinds`/`schema`, and start a fresh segment with the
                // widened schema. `ProgressiveArrowHandle` widens earlier segments on-the-fly on read.
                let incompatible = detect_incompatible_columns(&kinds, &chunk);
                if !incompatible.is_empty() {
                    if seg_rows > 0 {
                        let old_seg = seg_writer.finish()?;
                        prog.push_segment(old_seg)?;
                    }
                    for col_idx in incompatible {
                        kinds[col_idx] = InferredKind::Utf8;
                    }
                    let (new_schema, _) = build_schema_and_summaries(&col_names, &kinds);
                    schema = new_schema;
                    seg_writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;
                    seg_rows = 0;
                    seg_bytes = 0;
                    seg_started = Instant::now();
                }

                let batch = build_record_batch(&schema, &kinds, &chunk)?;
                let batch_rows = batch.num_rows();
                seg_writer.write_batch(&batch)?;
                seg_rows = seg_rows.saturating_add(batch_rows);
                seg_bytes = seg_bytes.saturating_add(chunk_bytes);
                chunk.clear();
                chunk_bytes = 0;

                if !stream_eof
                    && (seg_rows >= PROGRESSIVE_SEGMENT_ROWS
                        || seg_bytes >= PROGRESSIVE_SEGMENT_MAX_BYTES
                        || seg_started.elapsed() >= PROGRESSIVE_SEGMENT_FLUSH_INTERVAL)
                {
                    let finished_seg = seg_writer.finish()?;
                    prog.push_segment(finished_seg)?;
                    seg_writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;
                    seg_rows = 0;
                    seg_bytes = 0;
                    seg_started = Instant::now();
                }
            }

            if stream_eof {
                break;
            }
        }

        if seg_rows > 0 {
            let final_seg = seg_writer.finish()?;
            prog.push_segment(final_seg)?;
        }
        Ok(())
    })();

    let total_elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match tail_res {
        Ok(()) => prog.mark_complete(total_elapsed),
        Err(CairnError::Cancelled) => {
            prog.mark_failed("Query cancelled".to_string(), total_elapsed)
        }
        Err(e) => prog.mark_failed(e.to_string(), total_elapsed),
    }
    clear_active_stream_if_matching(active_stream, prog.session_id);
}

fn clear_active_stream_if_matching(
    slot: &Arc<Mutex<Option<Arc<ProgressiveArrowHandle>>>>,
    session_id: uuid::Uuid,
) {
    if let Ok(mut guard) = slot.lock() {
        if guard.as_ref().is_some_and(|h| h.session_id == session_id) {
            *guard = None;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_ipc::reader::FileReader;
    use rusqlite::Connection;

    #[test]
    fn blob_rows_flush_by_byte_budget_before_row_limit() -> CairnResult<()> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_error)?;
        conn.execute_batch("CREATE TABLE blobs (id INTEGER PRIMARY KEY, payload BLOB NOT NULL);")
            .map_err(map_sqlite_error)?;

        let row_count = 160usize;
        let payload_len = 128 * 1024;
        let mut payload = vec![0x5Au8; payload_len];
        {
            let mut ins = conn
                .prepare("INSERT INTO blobs (id, payload) VALUES (?1, ?2)")
                .map_err(map_sqlite_error)?;
            for i in 0..row_count {
                payload[0] = (i & 0xFF) as u8;
                ins.execute(rusqlite::params![i as i64, &payload])
                    .map_err(map_sqlite_error)?;
            }
        }

        let spill_dir = tempfile::tempdir()?;
        let mut stmt = conn
            .prepare("SELECT id, payload FROM blobs ORDER BY id")
            .map_err(map_sqlite_error)?;
        let cancel = CancellationToken::new();
        let (handle, _) =
            stream_statement_to_arrow_cancellable(&mut stmt, spill_dir.path(), &cancel)?;

        assert_eq!(handle.total_rows, row_count as u64);
        let reader = FileReader::try_new(File::open(&handle.file_path)?, None)?;
        let num_batches = reader.num_batches();
        // 160 * 128 KiB = 20 MiB > 2 * 8 MiB, so must split into >= 3 batches even though 160 < 4096.
        assert!(
            num_batches >= 3,
            "expected >= 3 byte-budgeted batches, got {num_batches}"
        );

        let slice_bytes = handle.read_slice_ipc(100, 10)?;
        let stream_reader =
            arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(slice_bytes), None)?;
        let batches: Vec<RecordBatch> = stream_reader.collect::<Result<Vec<_>, _>>()?;
        let fetched_rows: usize = batches.iter().map(RecordBatch::num_rows).sum();
        assert_eq!(fetched_rows, 10);
        let first_bin = batches[0]
            .column(1)
            .as_any()
            .downcast_ref::<BinaryArray>()
            .ok_or_else(|| CairnError::internal("expected BinaryArray"))?;
        assert_eq!(first_bin.value(0).len(), payload_len);
        assert_eq!(first_bin.value(0)[0], 100u8);
        Ok(())
    }
}
