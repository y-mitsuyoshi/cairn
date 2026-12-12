//! Secure temporary file spill pagers (Apache Arrow IPC & indexed NDJSON).
//!
//! Security & resource guarantees:
//! - Spill directory created with `0700` on Unix.
//! - Spill files created with `0600` on Unix (and user-scoped temp directory on Windows).
//! - Deterministic RAII cleanup on `Drop`.
//! - Startup orphan sweep removes files left behind by abnormal process termination.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use arrow_array::RecordBatch;
use arrow_ipc::reader::FileReader;
use arrow_ipc::writer::{FileWriter, StreamWriter};
use arrow_schema::SchemaRef;
use uuid::Uuid;

use crate::error::{CairnError, CairnResult};

/// Default application-scoped spill directory under the OS temporary folder.
pub fn default_spill_dir() -> PathBuf {
    std::env::temp_dir().join("cairn-spill")
}

/// Ensure the spill directory exists with restrictive permissions (`0700` on Unix).
pub fn ensure_spill_dir(dir: &Path) -> CairnResult<()> {
    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(dir)?;
        }
        #[cfg(not(unix))]
        {
            fs::create_dir_all(dir)?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(dir, perms)?;
    }
    Ok(())
}

/// Create a brand-new spill file with `0600` permissions on Unix (`create_new` avoids symlink races).
fn create_secure_spill_file(path: &Path) -> CairnResult<File> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

/// Remove orphaned `.arrow`, `.ndjson`, and `.idx` spill files older than `max_age`.
/// Pass `Duration::ZERO` on startup to sweep all leftover files from previous runs.
pub fn sweep_orphan_spill_files(dir: &Path, max_age: Duration) -> CairnResult<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let now = SystemTime::now();
    let mut removed = 0usize;

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_spill_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| matches!(ext, "arrow" | "ndjson" | "idx"));
        if !is_spill_ext {
            continue;
        }
        let should_delete = if max_age.is_zero() {
            true
        } else if let Ok(meta) = entry.metadata() {
            meta.modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= max_age)
        } else {
            false
        };

        if should_delete && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }

    Ok(removed)
}

/// Incremental writer spilling Arrow `RecordBatch` chunks into a `0600` Arrow IPC file.
pub struct ArrowPageWriter {
    session_id: Uuid,
    file_path: PathBuf,
    schema: SchemaRef,
    writer: Option<FileWriter<File>>,
    batch_row_counts: Vec<usize>,
    total_rows: u64,
    finished: bool,
}

impl ArrowPageWriter {
    pub fn create(spill_dir: &Path, schema: SchemaRef) -> CairnResult<Self> {
        ensure_spill_dir(spill_dir)?;
        let session_id = Uuid::new_v4();
        let file_path = spill_dir.join(format!("cairn-{session_id}.arrow"));
        let file = create_secure_spill_file(&file_path)?;
        let writer = FileWriter::try_new(file, &schema)?;

        Ok(Self {
            session_id,
            file_path,
            schema,
            writer: Some(writer),
            batch_row_counts: Vec::new(),
            total_rows: 0,
            finished: false,
        })
    }

    pub fn write_batch(&mut self, batch: &RecordBatch) -> CairnResult<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| CairnError::internal("arrow writer already finalized"))?;
        let rows = batch.num_rows();
        if rows == 0 {
            return Ok(());
        }
        writer.write(batch)?;
        self.batch_row_counts.push(rows);
        self.total_rows = self.total_rows.saturating_add(rows as u64);
        Ok(())
    }

    pub fn finish(mut self) -> CairnResult<ArrowPageHandle> {
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| CairnError::internal("arrow writer already finalized"))?;
        writer.finish()?;
        self.finished = true;

        Ok(ArrowPageHandle {
            session_id: self.session_id,
            file_path: self.file_path.clone(),
            schema: Arc::clone(&self.schema),
            batch_row_counts: std::mem::take(&mut self.batch_row_counts),
            total_rows: self.total_rows,
        })
    }
}

impl Drop for ArrowPageWriter {
    fn drop(&mut self) {
        if !self.finished {
            // Release file handle before removing incomplete spill file.
            let _ = self.writer.take();
            let _ = fs::remove_file(&self.file_path);
        }
    }
}

/// Handle to a finalized Arrow IPC spill file with viewport slicing and RAII cleanup.
#[derive(Debug)]
pub struct ArrowPageHandle {
    pub session_id: Uuid,
    pub file_path: PathBuf,
    pub schema: SchemaRef,
    batch_row_counts: Vec<usize>,
    pub total_rows: u64,
}

impl ArrowPageHandle {
    /// Extract `[offset .. offset + limit)` rows and serialize ONLY that viewport slice
    /// as an Arrow IPC Stream byte buffer for Tauri Binary IPC transfer.
    pub fn read_slice_ipc(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        let mut out_bytes = Vec::new();
        let mut stream_writer = StreamWriter::try_new(&mut out_bytes, &self.schema)?;

        if limit == 0 || offset >= self.total_rows || self.batch_row_counts.is_empty() {
            stream_writer.finish()?;
            drop(stream_writer);
            return Ok(out_bytes);
        }

        let file = File::open(&self.file_path)?;
        let mut reader = FileReader::try_new(file, None)?;

        let mut remaining = limit;
        let mut batch_start_row: u64 = 0;

        for (batch_idx, &batch_rows) in self.batch_row_counts.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let batch_end_row = batch_start_row.saturating_add(batch_rows as u64);
            if batch_end_row <= offset {
                batch_start_row = batch_end_row;
                continue;
            }

            reader.set_index(batch_idx)?;
            let batch = reader
                .next()
                .transpose()?
                .ok_or_else(|| CairnError::internal("unexpected end of arrow IPC file"))?;

            let slice_start = usize::try_from(offset.saturating_sub(batch_start_row))
                .map_err(|_| CairnError::invalid_input("row offset overflow"))?;
            let available = batch.num_rows().saturating_sub(slice_start);
            let take = available.min(remaining);

            if take > 0 {
                let sliced = batch.slice(slice_start, take);
                stream_writer.write(&sliced)?;
                remaining -= take;
            }

            batch_start_row = batch_end_row;
        }

        stream_writer.finish()?;
        drop(stream_writer);
        Ok(out_bytes)
    }
}

impl Drop for ArrowPageHandle {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file_path);
    }
}

/// Incremental writer spilling JSON documents to a `0600` NDJSON file plus an O(1) offset index.
pub struct NdjsonPageWriter {
    session_id: Uuid,
    data_path: PathBuf,
    index_path: PathBuf,
    data_writer: Option<BufWriter<File>>,
    index_writer: Option<BufWriter<File>>,
    current_offset: u64,
    total_items: u64,
    finished: bool,
}

impl NdjsonPageWriter {
    pub fn create(spill_dir: &Path) -> CairnResult<Self> {
        ensure_spill_dir(spill_dir)?;
        let session_id = Uuid::new_v4();
        let data_path = spill_dir.join(format!("cairn-{session_id}.ndjson"));
        let index_path = spill_dir.join(format!("cairn-{session_id}.idx"));

        let data_file = create_secure_spill_file(&data_path)?;
        let index_file = match create_secure_spill_file(&index_path) {
            Ok(f) => f,
            Err(err) => {
                drop(data_file);
                let _ = fs::remove_file(&data_path);
                return Err(err);
            }
        };

        Ok(Self {
            session_id,
            data_path,
            index_path,
            data_writer: Some(BufWriter::new(data_file)),
            index_writer: Some(BufWriter::new(index_file)),
            current_offset: 0,
            total_items: 0,
            finished: false,
        })
    }

    /// Append a single JSON document line (newlines inside input are normalized away).
    pub fn push_json_line(&mut self, json_line: &str) -> CairnResult<()> {
        let data_writer = self
            .data_writer
            .as_mut()
            .ok_or_else(|| CairnError::internal("ndjson writer already finalized"))?;
        let index_writer = self
            .index_writer
            .as_mut()
            .ok_or_else(|| CairnError::internal("ndjson index writer already finalized"))?;

        index_writer.write_all(&self.current_offset.to_le_bytes())?;

        let sanitized = if json_line.contains(['\n', '\r']) {
            json_line.replace(['\n', '\r'], " ")
        } else {
            json_line.to_string()
        };
        let bytes = sanitized.as_bytes();
        data_writer.write_all(bytes)?;
        data_writer.write_all(b"\n")?;

        self.current_offset = self
            .current_offset
            .saturating_add(bytes.len() as u64)
            .saturating_add(1);
        self.total_items = self.total_items.saturating_add(1);
        Ok(())
    }

    pub fn finish(mut self) -> CairnResult<NdjsonPageHandle> {
        if let Some(mut dw) = self.data_writer.take() {
            dw.flush()?;
        }
        if let Some(mut iw) = self.index_writer.take() {
            iw.flush()?;
        }
        self.finished = true;

        Ok(NdjsonPageHandle {
            session_id: self.session_id,
            data_path: self.data_path.clone(),
            index_path: self.index_path.clone(),
            total_items: self.total_items,
        })
    }
}

impl Drop for NdjsonPageWriter {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.data_writer.take();
            let _ = self.index_writer.take();
            let _ = fs::remove_file(&self.data_path);
            let _ = fs::remove_file(&self.index_path);
        }
    }
}

/// Handle to an indexed NDJSON spill file supporting O(1) seek slicing and RAII cleanup.
#[derive(Debug)]
pub struct NdjsonPageHandle {
    pub session_id: Uuid,
    pub data_path: PathBuf,
    pub index_path: PathBuf,
    pub total_items: u64,
}

impl NdjsonPageHandle {
    /// Read `[offset .. offset + limit)` JSON lines using O(1) offset index seeking.
    pub fn read_slice(&self, offset: u64, limit: usize) -> CairnResult<Vec<String>> {
        if limit == 0 || offset >= self.total_items {
            return Ok(Vec::new());
        }

        let mut idx_file = File::open(&self.index_path)?;
        let idx_pos = offset
            .checked_mul(8)
            .ok_or_else(|| CairnError::invalid_input("ndjson offset overflow"))?;
        idx_file.seek(SeekFrom::Start(idx_pos))?;

        let mut offset_buf = [0u8; 8];
        idx_file.read_exact(&mut offset_buf)?;
        let start_byte = u64::from_le_bytes(offset_buf);

        let mut data_file = File::open(&self.data_path)?;
        data_file.seek(SeekFrom::Start(start_byte))?;
        let mut reader = BufReader::new(data_file);

        let mut items = Vec::with_capacity(limit.min(1024));
        for _ in 0..limit {
            let mut line = String::new();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            if line.ends_with('\n') {
                line.pop();
            }
            items.push(line);
        }
        Ok(items)
    }

    /// Read `[offset .. offset + limit)` lines concatenated as UTF-8 NDJSON bytes for Binary IPC.
    pub fn read_slice_bytes(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        let lines = self.read_slice(offset, limit)?;
        let mut out = Vec::new();
        for line in lines {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
        Ok(out)
    }
}

impl Drop for NdjsonPageHandle {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.data_path);
        let _ = fs::remove_file(&self.index_path);
    }
}
