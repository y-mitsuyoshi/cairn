//! Secure temporary file spill pagers (Apache Arrow IPC & indexed NDJSON) with
//! per-PID directory isolation, O(log B) prefix-sum lookup, 2-batch LRU viewport caching,
//! and O(1)-RAM streaming export.
//!
//! Security & resource guarantees:
//! - Spill directory uses a per-user base path and per-PID subdirectory (`pid-<pid>`)
//!   to avoid shared `/tmp` collisions and protect live sibling `cairn` instances from sweeps.
//! - Unix: rejects symlinks (`symlink_metadata`), verifies directory ownership, enforces `0700`
//!   on directories and `0600` (`create_new`) on spill files.
//! - Windows: resolves the current user SID via `whoami /user /fo csv /nh` (fallback `USERNAME`)
//!   and applies an inheritable owner-only DACL via safe `icacls` invocation (for both newly
//!   created and pre-existing directories), degrading gracefully if `icacls` is unavailable.
//! - Deterministic RAII cleanup on `Drop` (closing cached handles before unlink for Windows).
//! - Startup orphan sweep removes only dead-PID subdirectories and legacy loose spill files.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use arrow_array::builder::StringBuilder;
use arrow_array::{
    Array, ArrayRef, BinaryArray, BooleanArray, Float32Array, Float64Array, Int16Array, Int32Array,
    Int64Array, Int8Array, LargeBinaryArray, LargeStringArray, RecordBatch, StringArray,
    UInt16Array, UInt32Array, UInt64Array, UInt8Array,
};
use arrow_ipc::reader::FileReader;
use arrow_ipc::writer::{FileWriter, StreamWriter};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::driver::SqlDialect;
use crate::error::{CairnError, CairnResult};
use crate::lexer::{format_sql_literal, quote_sql_identifier};
use crate::secret::Redactor;

const WRITE_BUF_CAPACITY: usize = 64 * 1024;
const JS_MAX_SAFE_INTEGER: u64 = (1u64 << 53) - 1;
const PID_DIR_PREFIX: &str = "pid-";
const MAX_CACHED_BATCHES: usize = 1;
const MAX_CACHED_BATCH_BYTES: usize = 4 * 1024 * 1024;

/// Output format for full-dataset streaming export from Arrow IPC / NDJSON spill files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Csv,
    Json,
    Ndjson,
    Sql,
}

fn default_csv_formula_guard() -> bool {
    true
}

/// Configuration for streaming result export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub table_name: Option<String>,
    pub dialect: Option<SqlDialect>,
    #[serde(default = "default_csv_formula_guard")]
    pub csv_formula_guard: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            table_name: None,
            dialect: None,
            csv_formula_guard: true,
        }
    }
}

/// Summary returned after streaming a full spill session to a writer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSummary {
    pub rows_exported: u64,
    pub bytes_written: u64,
}

/// Default application- and user-scoped base spill directory under the OS temporary folder.
///
/// Using a user-scoped suffix on Unix avoids multi-user `/tmp/cairn-spill` pre-creation DoS.
pub fn default_spill_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(uid) = current_unix_uid() {
            return std::env::temp_dir().join(format!("cairn-spill-{uid}"));
        }
        if let Ok(user) = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")) {
            let safe_user: String = user
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(32)
                .collect();
            if !safe_user.is_empty() {
                return std::env::temp_dir().join(format!("cairn-spill-{safe_user}"));
            }
        }
    }
    std::env::temp_dir().join("cairn-spill")
}

/// Return the per-process spill subdirectory `<base_dir>/pid-<pid>` (without double-nesting).
pub fn pid_spill_dir(base_dir: &Path) -> PathBuf {
    let expected_name = format!("{PID_DIR_PREFIX}{}", std::process::id());
    if base_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == expected_name)
    {
        base_dir.to_path_buf()
    } else {
        base_dir.join(expected_name)
    }
}

/// Check whether `meta` (obtained via `fs::symlink_metadata`) represents a symbolic link or,
/// on Windows, a directory junction / name-surrogate reparse point.
///
/// Uses Rust's safe `std::fs::FileType` classification rather than raw `FILE_ATTRIBUTE_REPARSE_POINT`
/// (`0x0400`) so benign Windows reparse points — MSIX WOF / `AppExecLink`, CompactOS `System32`
/// binaries, and OneDrive Files On-Demand cloud placeholders — are NOT falsely rejected while
/// symbolic links (`IO_REPARSE_TAG_SYMLINK`) and NTFS directory junctions (`IO_REPARSE_TAG_MOUNT_POINT`)
/// remain strictly blocked.
pub fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    let ft = meta.file_type();
    #[cfg(windows)]
    {
        ft.is_symlink() || (!ft.is_file() && !ft.is_dir())
    }
    #[cfg(not(windows))]
    {
        ft.is_symlink()
    }
}

/// Resolve the current process's effective Unix UID safely without `unsafe` (cached in `OnceLock`).
///
/// Uses `/proc/self` metadata on Linux and falls back to creating a 0-byte `NamedTempFile` on
/// macOS/BSD so directory ownership verification works reliably across all Unix targets.
#[cfg(unix)]
pub fn current_unix_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::OnceLock;

    static CURRENT_UID: OnceLock<Option<u32>> = OnceLock::new();
    *CURRENT_UID.get_or_init(|| {
        if let Ok(meta) = fs::metadata("/proc/self") {
            return Some(meta.uid());
        }
        tempfile::NamedTempFile::new()
            .ok()
            .and_then(|tmp| tmp.as_file().metadata().ok())
            .map(|meta| meta.uid())
    })
}

/// Parse the Windows user SID from `whoami /user /fo csv /nh` output (`"DOMAIN\User","S-1-5-21-..."`).
pub fn parse_windows_whoami_sid(csv_output: &str) -> Option<String> {
    let line = csv_output.lines().find(|l| !l.trim().is_empty())?.trim();
    let last_part = line.rsplit(',').next()?.trim().trim_matches('"').trim();
    if last_part.starts_with("S-1-")
        && last_part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        Some(format!("*{last_part}"))
    } else {
        None
    }
}

/// Validate a Windows `icacls` principal string (`*S-1-...` SID or `DOMAIN\User` / `User`),
/// rejecting `icacls` metacharacters (`:`, `(`, `)`, `*` outside SID prefix, control chars).
pub fn is_safe_windows_principal(principal: &str) -> bool {
    if principal.is_empty() || principal.len() > 256 || principal.trim() != principal {
        return false;
    }
    if let Some(sid) = principal.strip_prefix('*') {
        return sid.starts_with("S-1-")
            && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    }
    !principal.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                ':' | '(' | ')' | '*' | '/' | '"' | ';' | '&' | '|' | '<' | '>'
            )
    })
}

/// Validate a candidate Windows `%SystemRoot%` path (`<Drive>:\...`, absolute, no `..` or controls).
pub fn validate_windows_system_root(raw: &str) -> Option<PathBuf> {
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '?' | '*'))
    {
        return None;
    }
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    for segment in trimmed[3..].split(['\\', '/']) {
        if segment == ".." {
            return None;
        }
    }
    Some(PathBuf::from(trimmed))
}

#[cfg(windows)]
fn resolve_windows_system32_exe(exe_name: &str) -> CairnResult<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::with_capacity(2);
    if let Ok(env_root) = std::env::var("SystemRoot") {
        if let Some(validated) = validate_windows_system_root(&env_root) {
            roots.push(validated);
        }
    }
    let fallback = PathBuf::from(r"C:\Windows");
    if !roots
        .iter()
        .any(|r| r.as_os_str().eq_ignore_ascii_case(fallback.as_os_str()))
    {
        roots.push(fallback);
    }

    for root in roots {
        let Ok(root_meta) = fs::symlink_metadata(&root) else {
            continue;
        };
        if is_symlink_or_reparse_point(&root_meta) || !root_meta.is_dir() {
            continue;
        }
        let sys32 = root.join("System32");
        let Ok(sys32_meta) = fs::symlink_metadata(&sys32) else {
            continue;
        };
        if is_symlink_or_reparse_point(&sys32_meta) || !sys32_meta.is_dir() {
            continue;
        }
        let candidate = sys32.join(exe_name);
        let Ok(exe_meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !is_symlink_or_reparse_point(&exe_meta) && exe_meta.is_file() {
            return Ok(candidate);
        }
    }

    Err(CairnError::storage(format!(
        "unable to locate verified Windows System32 executable `{exe_name}`"
    )))
}

/// Apply an inheritable owner-only DACL on Windows using canonical `%SystemRoot%\System32\icacls.exe`.
///
/// Prefers the exact user SID resolved via canonical `whoami.exe` (falling back to validated
/// `USERDOMAIN\USERNAME` / `USERNAME`), propagates any `icacls` failure, and caches directories
/// in `HARDENED_DIRS` strictly on confirmed success.
#[cfg(windows)]
fn apply_windows_owner_only_dir_acl(dir: &Path) -> CairnResult<()> {
    use std::collections::HashSet;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::sync::OnceLock;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    static HARDENED_DIRS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let cache = HARDENED_DIRS.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(guard) = cache.lock() {
        if guard.contains(dir) {
            return Ok(());
        }
    }

    let meta = fs::symlink_metadata(dir)?;
    if is_symlink_or_reparse_point(&meta) || !meta.is_dir() {
        return Err(CairnError::storage(format!(
            "refusing to apply ACL to symlink/junction or non-directory `{}`",
            dir.display()
        )));
    }

    static USER_PRINCIPAL: OnceLock<Option<String>> = OnceLock::new();
    let principal = USER_PRINCIPAL.get_or_init(|| {
        if let Ok(whoami_exe) = resolve_windows_system32_exe("whoami.exe") {
            if let Ok(output) = Command::new(&whoami_exe)
                .args(["/user", "/fo", "csv", "/nh"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    if let Some(sid) = parse_windows_whoami_sid(&stdout) {
                        if is_safe_windows_principal(&sid) {
                            return Some(sid);
                        }
                    }
                }
            }
        }
        let username = std::env::var("USERNAME").ok()?;
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate = match std::env::var("USERDOMAIN") {
            Ok(domain) if !domain.trim().is_empty() => {
                format!("{}\\{trimmed}", domain.trim())
            }
            _ => trimmed.to_string(),
        };
        if is_safe_windows_principal(&candidate) {
            Some(candidate)
        } else {
            None
        }
    });

    let principal = principal.as_deref().ok_or_else(|| {
        CairnError::storage("failed to resolve safe Windows user identity for directory ACL")
    })?;
    if !is_safe_windows_principal(principal) {
        return Err(CairnError::storage(
            "resolved Windows user identity failed ACL safety validation",
        ));
    }

    let icacls_exe = resolve_windows_system32_exe("icacls.exe")?;
    let grant_spec = format!("{principal}:(OI)(CI)F");

    let output = Command::new(&icacls_exe)
        .arg(dir)
        .args(["/inheritance:r", "/grant:r", &grant_spec])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| CairnError::storage(format!("failed to invoke Windows icacls.exe: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(CairnError::storage(format!(
            "Windows icacls ACL hardening failed for `{}` (exit {:?}): {} {}",
            dir.display(),
            output.status.code(),
            stderr.trim(),
            stdout.trim()
        )));
    }

    if let Ok(mut guard) = cache.lock() {
        guard.insert(dir.to_path_buf());
    }
    Ok(())
}

/// Ensure a directory exists with restrictive permissions (`0700` on Unix, owner-only DACL on Windows)
/// and reject symlinked or NTFS-junction paths to prevent symlink/reparse traversal attacks.
pub fn ensure_spill_dir(dir: &Path) -> CairnResult<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::storage(format!(
                    "refusing to use symlinked or junction directory `{}`",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(CairnError::storage(format!(
                    "spill path `{}` exists and is not a directory",
                    dir.display()
                )));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if let Some(my_uid) = current_unix_uid() {
                    if meta.uid() != my_uid {
                        return Err(CairnError::storage(format!(
                            "spill directory `{}` is owned by another user",
                            dir.display()
                        )));
                    }
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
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
        Err(err) => return Err(CairnError::io(err)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Re-check symlink_metadata before chmod to guard against symlink replacement.
        let meta = fs::symlink_metadata(dir)?;
        if is_symlink_or_reparse_point(&meta) {
            return Err(CairnError::storage(format!(
                "refusing to chmod symlinked directory `{}`",
                dir.display()
            )));
        }
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(dir, perms)?;
    }

    #[cfg(windows)]
    {
        apply_windows_owner_only_dir_acl(dir)?;
    }

    Ok(())
}

/// Ensure both `base_dir` and its per-PID subdirectory `<base_dir>/pid-<pid>` exist securely.
fn ensure_pid_spill_dir(base_dir: &Path) -> CairnResult<PathBuf> {
    ensure_spill_dir(base_dir)?;
    let pid_dir = pid_spill_dir(base_dir);
    if pid_dir != base_dir {
        ensure_spill_dir(&pid_dir)?;
    }
    Ok(pid_dir)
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

/// Check whether a process ID is currently alive using safe OS primitives.
///
/// Returns `true` conservatively if liveness cannot be determined.
fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }

    #[cfg(target_os = "linux")]
    {
        if Path::new("/proc").is_dir() {
            return Path::new(&format!("/proc/{pid}")).exists();
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    {
        if i32::try_from(pid).is_err() {
            return false;
        }
        if let Ok(output) = std::process::Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .output()
        {
            if output.status.success() {
                return !String::from_utf8_lossy(&output.stdout).trim().is_empty();
            }
            return false;
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if i32::try_from(pid).is_err() {
            return false;
        }
        if let Ok(tasklist_exe) = resolve_windows_system32_exe("tasklist.exe") {
            if let Ok(output) = std::process::Command::new(&tasklist_exe)
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let needle = format!(",\"{pid}\",");
                    return stdout.contains(&needle);
                }
            }
        }
    }

    true
}

fn is_spill_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext, "arrow" | "ndjson" | "idx" | "duckdb" | "wal"))
}

fn should_delete_by_age(meta: &fs::Metadata, now: SystemTime, max_age: Duration) -> bool {
    if max_age.is_zero() {
        return true;
    }
    meta.modified()
        .ok()
        .and_then(|m| now.duration_since(m).ok())
        .is_some_and(|age| age >= max_age)
}

fn sweep_spill_files_in_dir(dir: &Path, now: SystemTime, max_age: Duration) -> CairnResult<usize> {
    let mut removed = 0usize;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || !is_spill_extension(&path) {
            continue;
        }
        if should_delete_by_age(&meta, now, max_age) && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Remove orphaned `.arrow`, `.ndjson`, and `.idx` spill files older than `max_age`.
///
/// Cross-instance safety:
/// - Subdirectories named `pid-<pid>` belonging to the current process or any live sibling
///   process are NEVER swept (preventing a second `cairn` launch from deleting active sessions).
/// - Subdirectories named `pid-<dead_pid>` whose process is no longer alive are swept and
///   removed once empty.
/// - Legacy loose spill files directly under `base_dir` are swept according to `max_age`.
pub fn sweep_orphan_spill_files(dir: &Path, max_age: Duration) -> CairnResult<usize> {
    let Ok(root_meta) = fs::symlink_metadata(dir) else {
        return Ok(0);
    };
    if is_symlink_or_reparse_point(&root_meta) || !root_meta.is_dir() {
        return Ok(0);
    }

    let now = SystemTime::now();
    let mut removed = 0usize;

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) {
            continue;
        }

        if meta.is_dir() {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(pid_str) = name.strip_prefix(PID_DIR_PREFIX) {
                if let Ok(pid) = pid_str.parse::<u32>() {
                    if is_process_alive(pid) {
                        continue;
                    }
                    removed += sweep_spill_files_in_dir(&path, now, max_age)?;
                    let _ = fs::remove_dir(&path);
                }
            }
            continue;
        }

        if meta.is_file()
            && is_spill_extension(&path)
            && should_delete_by_age(&meta, now, max_age)
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }

    Ok(removed)
}

/// Incremental buffered writer spilling Arrow `RecordBatch` chunks into a `0600` Arrow IPC file.
pub struct ArrowPageWriter {
    session_id: Uuid,
    file_path: PathBuf,
    schema: SchemaRef,
    writer: Option<FileWriter<BufWriter<File>>>,
    batch_row_counts: Vec<usize>,
    batch_row_offsets: Vec<u64>,
    total_rows: u64,
    finished: bool,
}

impl ArrowPageWriter {
    pub fn create(spill_dir: &Path, schema: SchemaRef) -> CairnResult<Self> {
        let pid_dir = ensure_pid_spill_dir(spill_dir)?;
        let session_id = Uuid::new_v4();
        let file_path = pid_dir.join(format!("cairn-{session_id}.arrow"));
        let file = create_secure_spill_file(&file_path)?;
        let buffered = BufWriter::with_capacity(WRITE_BUF_CAPACITY, file);
        let writer = FileWriter::try_new(buffered, &schema)?;

        Ok(Self {
            session_id,
            file_path,
            schema,
            writer: Some(writer),
            batch_row_counts: Vec::new(),
            batch_row_offsets: Vec::new(),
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
        self.batch_row_offsets.push(self.total_rows);
        Ok(())
    }

    pub fn finish(mut self) -> CairnResult<ArrowPageHandle> {
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| CairnError::internal("arrow writer already finalized"))?;
        writer.finish()?;
        drop(writer);
        self.finished = true;

        Ok(ArrowPageHandle {
            session_id: self.session_id,
            file_path: self.file_path.clone(),
            schema: Arc::clone(&self.schema),
            batch_row_counts: std::mem::take(&mut self.batch_row_counts),
            batch_row_offsets: std::mem::take(&mut self.batch_row_offsets),
            total_rows: self.total_rows,
            reader_state: Mutex::new(ArrowReaderState::default()),
        })
    }
}

impl Drop for ArrowPageWriter {
    fn drop(&mut self) {
        if !self.finished {
            // Release file handle before removing incomplete spill file (required on Windows).
            let _ = self.writer.take();
            let _ = fs::remove_file(&self.file_path);
        }
    }
}

#[derive(Default)]
struct ArrowReaderState {
    reader: Option<FileReader<File>>,
    lru_batches: Vec<(usize, RecordBatch)>,
}

/// Handle to a finalized Arrow IPC spill file with O(log B) prefix-sum lookup, 2-batch LRU
/// viewport caching, O(1)-RAM streaming export, projected column stats, and RAII cleanup.
pub struct ArrowPageHandle {
    pub session_id: Uuid,
    pub file_path: PathBuf,
    pub schema: SchemaRef,
    batch_row_counts: Vec<usize>,
    batch_row_offsets: Vec<u64>,
    pub total_rows: u64,
    reader_state: Mutex<ArrowReaderState>,
}

impl fmt::Debug for ArrowPageHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArrowPageHandle")
            .field("session_id", &self.session_id)
            .field("file_path", &self.file_path)
            .field("total_rows", &self.total_rows)
            .field("batch_count", &self.batch_row_counts.len())
            .finish()
    }
}

impl ArrowPageHandle {
    pub(crate) fn has_batches(&self) -> bool {
        !self.batch_row_counts.is_empty() && self.total_rows > 0
    }

    /// Open an independent single-column projected `FileReader` for analytics/stats scans
    /// without contending with the viewport reader cache.
    pub(crate) fn open_projected_reader(
        &self,
        column_index: usize,
    ) -> CairnResult<FileReader<File>> {
        let file = File::open(&self.file_path)?;
        Ok(FileReader::try_new(file, Some(vec![column_index]))?)
    }

    /// Release cached Arrow `RecordBatch` buffers and close the cached file handle so
    /// inactive tabs consume minimal RAM and zero open OS file descriptors. Subsequent
    /// `read_slice_ipc` calls transparently reopen the spill file on demand.
    pub fn evict_cache(&self) {
        if let Ok(mut guard) = self.reader_state.lock() {
            guard.lru_batches.clear();
            guard.lru_batches.shrink_to_fit();
            let _ = guard.reader.take();
        }
    }

    /// Extract `[offset .. offset + limit)` rows as sliced Arrow `RecordBatch`es using `O(log B)`
    /// prefix-sum lookup and the byte-capped LRU batch cache.
    pub(crate) fn read_slice_batches(
        &self,
        offset: u64,
        limit: usize,
    ) -> CairnResult<Vec<RecordBatch>> {
        if limit == 0 || offset >= self.total_rows || self.batch_row_counts.is_empty() {
            return Ok(Vec::new());
        }

        let start_batch_idx = self.batch_row_offsets.partition_point(|&end| end <= offset);
        let mut batch_start_row = if start_batch_idx == 0 {
            0
        } else {
            self.batch_row_offsets[start_batch_idx - 1]
        };

        let mut state = self
            .reader_state
            .lock()
            .map_err(|_| CairnError::internal("arrow reader cache mutex poisoned"))?;

        let mut out_batches = Vec::with_capacity(2);
        let mut remaining = limit;
        for batch_idx in start_batch_idx..self.batch_row_counts.len() {
            if remaining == 0 {
                break;
            }
            let batch_end_row = self.batch_row_offsets[batch_idx];

            let batch = if let Some(pos) = state
                .lru_batches
                .iter()
                .position(|(cached_idx, _)| *cached_idx == batch_idx)
            {
                let entry = state.lru_batches.remove(pos);
                let cloned = entry.1.clone();
                state.lru_batches.insert(0, entry);
                cloned
            } else {
                if state.reader.is_none() {
                    let file = File::open(&self.file_path)?;
                    state.reader = Some(FileReader::try_new(file, None)?);
                }
                let reader = state
                    .reader
                    .as_mut()
                    .ok_or_else(|| CairnError::internal("arrow reader cache uninitialized"))?;
                reader.set_index(batch_idx)?;
                let decoded = reader
                    .next()
                    .transpose()?
                    .ok_or_else(|| CairnError::internal("unexpected end of arrow IPC file"))?;
                let batch_mem = decoded.get_array_memory_size();
                if batch_mem <= MAX_CACHED_BATCH_BYTES {
                    state.lru_batches.insert(0, (batch_idx, decoded.clone()));
                    state.lru_batches.truncate(MAX_CACHED_BATCHES);
                    while state.lru_batches.len() > 1 {
                        let total_mem: usize = state
                            .lru_batches
                            .iter()
                            .map(|(_, b)| b.get_array_memory_size())
                            .sum();
                        if total_mem <= MAX_CACHED_BATCH_BYTES {
                            break;
                        }
                        state.lru_batches.pop();
                    }
                } else {
                    // Wide batch exceeds per-handle cache budget: drop promptly after slicing.
                    state.lru_batches.clear();
                }
                decoded
            };

            let slice_start = usize::try_from(offset.saturating_sub(batch_start_row))
                .map_err(|_| CairnError::invalid_input("row offset overflow"))?;
            let available = batch.num_rows().saturating_sub(slice_start);
            let take = available.min(remaining);

            if take > 0 {
                out_batches.push(batch.slice(slice_start, take));
                remaining -= take;
            }

            batch_start_row = batch_end_row;
        }

        Ok(out_batches)
    }

    /// Extract `[offset .. offset + limit)` rows and serialize ONLY that viewport slice
    /// as an Arrow IPC Stream byte buffer for Tauri Binary IPC transfer.
    ///
    /// Uses `O(log B)` `partition_point` lookup over prefix-sum batch offsets and a byte-capped
    /// LRU cache (`MAX_CACHED_BATCHES`, `MAX_CACHED_BATCH_BYTES`) so consecutive virtual scroll
    /// slices serve quickly without retaining oversized wide-column batches in RAM.
    pub fn read_slice_ipc(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        let mut out_bytes = Vec::new();
        let mut stream_writer = StreamWriter::try_new(&mut out_bytes, &self.schema)?;
        for sliced in self.read_slice_batches(offset, limit)? {
            stream_writer.write(&sliced)?;
        }
        stream_writer.finish()?;
        drop(stream_writer);
        Ok(out_bytes)
    }

    /// Stream the ENTIRE Arrow IPC spill file to `writer` in O(1) memory (batch-by-batch)
    /// as RFC 4180 CSV, JSON, NDJSON, or dialect-quoted SQL `INSERT` statements.
    pub fn export_to_writer<W: Write>(
        &self,
        format: ExportFormat,
        opts: &ExportOptions,
        writer: &mut W,
        cancel: &CancellationToken,
    ) -> CairnResult<ExportSummary> {
        export_arrow_handles_to_writer(
            &self.schema,
            std::slice::from_ref(&self),
            format,
            opts,
            writer,
            cancel,
        )
    }

    /// Read up to `max_rows` rows from the Arrow IPC spill file as stringified cells.
    ///
    /// Intended for bounded internal scans (such as full-text database search) without
    /// allocating unbounded memory or leaking spill files.
    pub fn read_rows_as_text(
        &self,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<Vec<Option<String>>>> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if max_rows == 0 || !self.has_batches() {
            return Ok(Vec::new());
        }

        let file = File::open(&self.file_path)?;
        let reader = FileReader::try_new(file, None)?;
        let mut rows = Vec::with_capacity(max_rows.min(self.total_rows as usize));

        for batch_res in reader {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let batch = batch_res?;
            let num_rows = batch.num_rows();
            let num_cols = batch.num_columns();

            for row_idx in 0..num_rows {
                if rows.len() >= max_rows {
                    return Ok(rows);
                }
                if row_idx % 256 == 0 && cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                let mut row = Vec::with_capacity(num_cols);
                for col_idx in 0..num_cols {
                    row.push(arrow_cell_to_text(batch.column(col_idx).as_ref(), row_idx));
                }
                rows.push(row);
            }
        }

        Ok(rows)
    }
}

impl Drop for ArrowPageHandle {
    fn drop(&mut self) {
        // Drop any cached open file handle & batches BEFORE deleting the file (critical on Windows).
        if let Ok(mut guard) = self.reader_state.lock() {
            guard.lru_batches.clear();
            let _ = guard.reader.take();
        }
        let _ = fs::remove_file(&self.file_path);
    }
}

/// Live status snapshot of a progressive multi-segment Arrow IPC spill session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressiveSessionStatus {
    pub session_id: Uuid,
    pub total_rows: u64,
    pub is_streaming: bool,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

struct ProgressiveArrowInner {
    schema: SchemaRef,
    segments: Vec<Arc<ArrowPageHandle>>,
    segment_row_offsets: Vec<u64>,
    total_rows: u64,
    is_complete: bool,
    elapsed_ms: u64,
    error: Option<String>,
}

/// Multi-segment progressive Arrow IPC handle allowing Page 0 to be served immediately
/// after the first batch is finalized on disk while subsequent segments stream in the background.
///
/// Concurrency, security & memory invariants:
/// - Every segment is an immutable, finalized `0600` `ArrowPageHandle` on disk, eliminating
///   concurrent reader/writer races on Arrow IPC file footers.
/// - `read_slice_ipc` holds the `RwLock` only to snapshot overlapping `Arc<ArrowPageHandle>`
///   segments and performs all disk I/O lock-free.
/// - Inactive segment batch caches are evicted automatically when scrolling across segments so
///   resident memory stays bounded (`<= 1..2` cached batches) even across 10,000,000+ rows.
/// - Dropping `ProgressiveArrowHandle` cancels the producer token and deterministically unlinks
///   every segment spill file once both session and producer drop their `Arc`s.
pub struct ProgressiveArrowHandle {
    pub session_id: Uuid,
    inner: RwLock<ProgressiveArrowInner>,
    cancel: CancellationToken,
    started_at: Instant,
    done_notify: Arc<Notify>,
}

impl fmt::Debug for ProgressiveArrowHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (total_rows, segs, complete) = match self.inner.read() {
            Ok(g) => (g.total_rows, g.segments.len(), g.is_complete),
            Err(_) => (0, 0, true),
        };
        f.debug_struct("ProgressiveArrowHandle")
            .field("session_id", &self.session_id)
            .field("total_rows", &total_rows)
            .field("segment_count", &segs)
            .field("is_complete", &complete)
            .finish()
    }
}

impl ProgressiveArrowHandle {
    /// Construct a progressive handle seeded with its finalized first segment (Page 0 fast path).
    pub fn from_first_segment(
        first: ArrowPageHandle,
        cancel: CancellationToken,
        started_at: Instant,
        is_complete: bool,
    ) -> Arc<Self> {
        let session_id = first.session_id;
        let schema = Arc::clone(&first.schema);
        let first_rows = first.total_rows;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut segments = Vec::new();
        let mut segment_row_offsets = Vec::new();
        if first_rows > 0 {
            segments.push(Arc::new(first));
            segment_row_offsets.push(first_rows);
        }
        Arc::new(Self {
            session_id,
            inner: RwLock::new(ProgressiveArrowInner {
                schema,
                segments,
                segment_row_offsets,
                total_rows: first_rows,
                is_complete,
                elapsed_ms,
                error: None,
            }),
            cancel,
            started_at,
            done_notify: Arc::new(Notify::new()),
        })
    }

    pub fn schema(&self) -> SchemaRef {
        match self.inner.read() {
            Ok(guard) => Arc::clone(&guard.schema),
            Err(_) => Arc::new(Schema::empty()),
        }
    }

    pub fn total_rows(&self) -> u64 {
        self.inner.read().map(|g| g.total_rows).unwrap_or(0)
    }

    pub fn first_segment_path(&self) -> Option<PathBuf> {
        self.inner
            .read()
            .ok()
            .and_then(|g| g.segments.first().map(|s| s.file_path.clone()))
    }

    pub fn is_complete(&self) -> bool {
        self.inner.read().map(|g| g.is_complete).unwrap_or(true)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Wait up to `timeout` for the background producer to finish or stop after cancellation.
    /// Returns `true` if the stream is now complete/stopped.
    pub async fn wait_stopped(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.done_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_complete() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.is_complete();
            }
        }
    }

    /// Append a finalized spill segment to the session, widening session schema columns to `Utf8`
    /// if a dynamic-affinity engine (SQLite) widened a column type in a later batch.
    pub fn push_segment(&self, segment: ArrowPageHandle) -> CairnResult<u64> {
        if segment.total_rows == 0 {
            return Ok(self.total_rows());
        }
        let mut guard = self
            .inner
            .write()
            .map_err(|_| CairnError::internal("progressive arrow handle rwlock poisoned"))?;

        let current_fields = guard.schema.fields();
        let seg_fields = segment.schema.fields();
        if current_fields.len() != seg_fields.len() {
            return Err(CairnError::protocol(format!(
                "progressive segment column count mismatch: expected {}, got {}",
                current_fields.len(),
                seg_fields.len()
            )));
        }

        if guard.schema.as_ref() != segment.schema.as_ref() {
            let merged_fields: Vec<Field> = current_fields
                .iter()
                .zip(seg_fields.iter())
                .map(|(cur, seg)| {
                    if cur.data_type() == seg.data_type() {
                        Field::new(cur.name(), cur.data_type().clone(), true)
                    } else {
                        Field::new(cur.name(), DataType::Utf8, true)
                    }
                })
                .collect();
            guard.schema = Arc::new(Schema::new(merged_fields));
        }

        let seg_rows = segment.total_rows;
        let next_total = guard.total_rows.saturating_add(seg_rows);
        guard.total_rows = next_total;
        guard.segment_row_offsets.push(next_total);
        guard.segments.push(Arc::new(segment));
        guard.elapsed_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(next_total)
    }

    pub fn mark_complete(&self, elapsed_ms: u64) {
        if let Ok(mut guard) = self.inner.write() {
            guard.is_complete = true;
            guard.elapsed_ms = elapsed_ms;
        }
        self.done_notify.notify_waiters();
    }

    pub fn mark_failed(&self, error: String, elapsed_ms: u64) {
        let safe_err = Redactor::redact(&error);
        if let Ok(mut guard) = self.inner.write() {
            guard.is_complete = true;
            guard.elapsed_ms = elapsed_ms;
            guard.error = Some(safe_err);
        }
        self.done_notify.notify_waiters();
    }

    pub fn status(&self) -> ProgressiveSessionStatus {
        match self.inner.read() {
            Ok(guard) => {
                let elapsed_ms = if guard.is_complete {
                    guard.elapsed_ms
                } else {
                    u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
                };
                ProgressiveSessionStatus {
                    session_id: self.session_id,
                    total_rows: guard.total_rows,
                    is_streaming: !guard.is_complete,
                    elapsed_ms,
                    error: guard.error.clone(),
                }
            }
            Err(_) => ProgressiveSessionStatus {
                session_id: self.session_id,
                total_rows: 0,
                is_streaming: false,
                elapsed_ms: 0,
                error: Some("internal state lock error".to_string()),
            },
        }
    }

    /// Evict cached Arrow batches and close open file descriptors across every segment.
    pub fn evict_cache(&self) {
        let segments: Vec<Arc<ArrowPageHandle>> = match self.inner.read() {
            Ok(guard) => guard.segments.clone(),
            Err(_) => return,
        };
        for seg in segments {
            seg.evict_cache();
        }
    }

    /// Snapshot finalized segments for full-column statistics once streaming has completed.
    pub(crate) fn snapshot_for_stats(&self) -> CairnResult<(SchemaRef, Vec<Arc<ArrowPageHandle>>)> {
        let guard = self
            .inner
            .read()
            .map_err(|_| CairnError::internal("progressive arrow handle rwlock poisoned"))?;
        if !guard.is_complete {
            return Err(CairnError::invalid_input(
                "Result set is still streaming; wait for completion or stop streaming before computing full-column statistics",
            ));
        }
        Ok((Arc::clone(&guard.schema), guard.segments.clone()))
    }

    /// Extract `[offset .. offset + limit)` rows across finalized segments as an Arrow IPC Stream.
    ///
    /// Lock-free during disk I/O and automatically evicts untouched segment caches when the
    /// session spans > 2 segments so resident RAM stays bounded across 10M+ row results.
    pub fn read_slice_ipc(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        let (schema, slices, evict_candidates) = {
            let guard = self
                .inner
                .read()
                .map_err(|_| CairnError::internal("progressive arrow handle rwlock poisoned"))?;
            let schema = Arc::clone(&guard.schema);
            if limit == 0 || offset >= guard.total_rows || guard.segments.is_empty() {
                (schema, Vec::new(), Vec::new())
            } else {
                let start_seg = guard
                    .segment_row_offsets
                    .partition_point(|&end| end <= offset);
                let mut seg_start_row = if start_seg == 0 {
                    0
                } else {
                    guard.segment_row_offsets[start_seg - 1]
                };
                let mut remaining = limit;
                let mut slices = Vec::with_capacity(2);
                let mut touched_end = start_seg;

                for seg_idx in start_seg..guard.segments.len() {
                    if remaining == 0 {
                        break;
                    }
                    let seg_end_row = guard.segment_row_offsets[seg_idx];
                    let local_offset = offset.saturating_sub(seg_start_row);
                    let seg_handle = Arc::clone(&guard.segments[seg_idx]);
                    let avail = usize::try_from(seg_handle.total_rows.saturating_sub(local_offset))
                        .unwrap_or(usize::MAX);
                    let take = avail.min(remaining);
                    if take > 0 {
                        slices.push((seg_handle, local_offset, take));
                        remaining -= take;
                    }
                    touched_end = seg_idx + 1;
                    seg_start_row = seg_end_row;
                }

                let evict_candidates: Vec<Arc<ArrowPageHandle>> = if guard.segments.len() > 2 {
                    guard
                        .segments
                        .iter()
                        .enumerate()
                        .filter(|&(idx, _)| idx < start_seg || idx >= touched_end)
                        .map(|(_, seg)| Arc::clone(seg))
                        .collect()
                } else {
                    Vec::new()
                };

                (schema, slices, evict_candidates)
            }
        };

        for old_seg in evict_candidates {
            old_seg.evict_cache();
        }

        let mut out_bytes = Vec::new();
        let mut stream_writer = StreamWriter::try_new(&mut out_bytes, &schema)?;
        for (seg_handle, local_offset, take) in slices {
            for batch in seg_handle.read_slice_batches(local_offset, take)? {
                let normalized = widen_batch_to_target_schema(&batch, &schema)?;
                stream_writer.write(&normalized)?;
            }
        }
        stream_writer.finish()?;
        drop(stream_writer);
        Ok(out_bytes)
    }

    /// Stream the ENTIRE completed progressive session across all segments in O(1) memory.
    pub fn export_to_writer<W: Write>(
        &self,
        format: ExportFormat,
        opts: &ExportOptions,
        writer: &mut W,
        cancel: &CancellationToken,
    ) -> CairnResult<ExportSummary> {
        let (schema, segments) = {
            let guard = self
                .inner
                .read()
                .map_err(|_| CairnError::internal("progressive arrow handle rwlock poisoned"))?;
            if !guard.is_complete {
                return Err(CairnError::invalid_input(
                    "Result set is still streaming; wait for completion or stop streaming before exporting all rows",
                ));
            }
            (Arc::clone(&guard.schema), guard.segments.clone())
        };
        let refs: Vec<&ArrowPageHandle> = segments.iter().map(Arc::as_ref).collect();
        export_arrow_handles_to_writer(&schema, &refs, format, opts, writer, cancel)
    }
}

impl Drop for ProgressiveArrowHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.done_notify.notify_waiters();
    }
}

fn widen_batch_to_target_schema(
    batch: &RecordBatch,
    target_schema: &SchemaRef,
) -> CairnResult<RecordBatch> {
    if batch.schema().as_ref() == target_schema.as_ref() {
        return Ok(batch.clone());
    }
    let row_count = batch.num_rows();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(target_schema.fields().len());
    for (col_idx, target_field) in target_schema.fields().iter().enumerate() {
        let col = batch.column(col_idx);
        if col.data_type() == target_field.data_type() {
            arrays.push(Arc::clone(col));
        } else {
            let mut builder = StringBuilder::with_capacity(row_count, row_count.saturating_mul(16));
            for row_idx in 0..row_count {
                match arrow_cell_to_text(col.as_ref(), row_idx) {
                    Some(text) => builder.append_value(text),
                    None => builder.append_null(),
                }
            }
            arrays.push(Arc::new(builder.finish()));
        }
    }
    Ok(RecordBatch::try_new(Arc::clone(target_schema), arrays)?)
}

fn export_arrow_handles_to_writer<W: Write>(
    schema: &SchemaRef,
    handles: &[&ArrowPageHandle],
    format: ExportFormat,
    opts: &ExportOptions,
    writer: &mut W,
    cancel: &CancellationToken,
) -> CairnResult<ExportSummary> {
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let mut cw = CountingWriter::new(writer);
    let fields = schema.fields();
    let col_names: Vec<&str> = fields.iter().map(|f| f.name().as_str()).collect();
    let mut rows_exported: u64 = 0;

    let dialect = opts.dialect.unwrap_or(SqlDialect::Ansi);
    let sql_prefix = if format == ExportFormat::Sql {
        let table_ident = quote_sql_identifier(
            opts.table_name.as_deref().unwrap_or("exported_table"),
            dialect,
        );
        let cols_joined = col_names
            .iter()
            .map(|c| quote_sql_identifier(c, dialect))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "INSERT INTO {table_ident} ({cols_joined}) VALUES ("
        ))
    } else {
        None
    };

    match format {
        ExportFormat::Csv => {
            for (idx, name) in col_names.iter().enumerate() {
                if idx > 0 {
                    cw.write_all(b",")?;
                }
                write_csv_cell(&mut cw, Some(name), opts.csv_formula_guard)?;
            }
            cw.write_all(b"\n")?;
        }
        ExportFormat::Json => {
            cw.write_all(b"[")?;
        }
        ExportFormat::Ndjson | ExportFormat::Sql => {}
    }

    for handle in handles {
        if !handle.has_batches() {
            continue;
        }
        let file = File::open(&handle.file_path)?;
        let reader = FileReader::try_new(file, None)?;

        for batch_res in reader {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let raw_batch = batch_res?;
            let batch = widen_batch_to_target_schema(&raw_batch, schema)?;
            let num_rows = batch.num_rows();
            let num_cols = batch.num_columns();

            for row_idx in 0..num_rows {
                if row_idx % 512 == 0 && cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }

                match format {
                    ExportFormat::Csv => {
                        for col_idx in 0..num_cols {
                            if col_idx > 0 {
                                cw.write_all(b",")?;
                            }
                            let cell = arrow_cell_to_text(batch.column(col_idx).as_ref(), row_idx);
                            write_csv_cell(&mut cw, cell.as_deref(), opts.csv_formula_guard)?;
                        }
                        cw.write_all(b"\n")?;
                    }
                    ExportFormat::Json => {
                        if rows_exported > 0 {
                            cw.write_all(b",\n")?;
                        } else {
                            cw.write_all(b"\n")?;
                        }
                        write_arrow_row_json(&mut cw, &batch, &col_names, row_idx)?;
                    }
                    ExportFormat::Ndjson => {
                        write_arrow_row_json(&mut cw, &batch, &col_names, row_idx)?;
                        cw.write_all(b"\n")?;
                    }
                    ExportFormat::Sql => {
                        if let Some(prefix) = sql_prefix.as_deref() {
                            cw.write_all(prefix.as_bytes())?;
                        }
                        for col_idx in 0..num_cols {
                            if col_idx > 0 {
                                cw.write_all(b", ")?;
                            }
                            let lit = arrow_cell_to_sql_literal(
                                batch.column(col_idx).as_ref(),
                                row_idx,
                                dialect,
                            );
                            cw.write_all(lit.as_bytes())?;
                        }
                        cw.write_all(b");\n")?;
                    }
                }

                rows_exported = rows_exported.saturating_add(1);
            }
        }
    }

    if format == ExportFormat::Json {
        if rows_exported > 0 {
            cw.write_all(b"\n]")?;
        } else {
            cw.write_all(b"]")?;
        }
    }
    cw.flush()?;

    Ok(ExportSummary {
        rows_exported,
        bytes_written: cw.bytes_written,
    })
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
        let pid_dir = ensure_pid_spill_dir(spill_dir)?;
        let session_id = Uuid::new_v4();
        let data_path = pid_dir.join(format!("cairn-{session_id}.ndjson"));
        let index_path = pid_dir.join(format!("cairn-{session_id}.idx"));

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
            data_writer: Some(BufWriter::with_capacity(WRITE_BUF_CAPACITY, data_file)),
            index_writer: Some(BufWriter::with_capacity(16 * 1024, index_file)),
            current_offset: 0,
            total_items: 0,
            finished: false,
        })
    }

    /// Append a single JSON document line without extra allocation when already newline-free.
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

        let sanitized: Cow<'_, str> = if json_line.contains(['\n', '\r']) {
            Cow::Owned(json_line.replace(['\n', '\r'], " "))
        } else {
            Cow::Borrowed(json_line)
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
            readers: Mutex::new(None),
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

struct NdjsonCachedReaders {
    idx_file: File,
    data_reader: BufReader<File>,
}

/// Handle to an indexed NDJSON spill file supporting O(1) seek slicing with cached file handles,
/// streaming export, and deterministic RAII cleanup.
pub struct NdjsonPageHandle {
    pub session_id: Uuid,
    pub data_path: PathBuf,
    pub index_path: PathBuf,
    pub total_items: u64,
    readers: Mutex<Option<NdjsonCachedReaders>>,
}

impl fmt::Debug for NdjsonPageHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NdjsonPageHandle")
            .field("session_id", &self.session_id)
            .field("data_path", &self.data_path)
            .field("index_path", &self.index_path)
            .field("total_items", &self.total_items)
            .finish()
    }
}

impl NdjsonPageHandle {
    fn with_seeked_reader<T>(
        &self,
        offset: u64,
        f: impl FnOnce(&mut BufReader<File>) -> CairnResult<T>,
    ) -> CairnResult<T> {
        let idx_pos = offset
            .checked_mul(8)
            .ok_or_else(|| CairnError::invalid_input("ndjson offset overflow"))?;

        let mut guard = self
            .readers
            .lock()
            .map_err(|_| CairnError::internal("ndjson reader lock poisoned"))?;
        if guard.is_none() {
            let idx_file = File::open(&self.index_path)?;
            let data_file = File::open(&self.data_path)?;
            *guard = Some(NdjsonCachedReaders {
                idx_file,
                data_reader: BufReader::new(data_file),
            });
        }

        let Some(cached) = guard.as_mut() else {
            return Err(CairnError::internal("ndjson cached readers unavailable"));
        };

        cached.idx_file.seek(SeekFrom::Start(idx_pos))?;
        let mut offset_buf = [0u8; 8];
        cached.idx_file.read_exact(&mut offset_buf)?;
        let start_byte = u64::from_le_bytes(offset_buf);

        cached.data_reader.seek(SeekFrom::Start(start_byte))?;
        f(&mut cached.data_reader)
    }

    /// Read `[offset .. offset + limit)` JSON lines using O(1) offset index seeking.
    pub fn read_slice(&self, offset: u64, limit: usize) -> CairnResult<Vec<String>> {
        if limit == 0 || offset >= self.total_items {
            return Ok(Vec::new());
        }

        self.with_seeked_reader(offset, |reader| {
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
        })
    }

    /// Close cached file handles and release read buffers for idle handles; subsequent
    /// slice reads reopen the `.ndjson` and `.idx` files transparently.
    pub fn evict_cache(&self) {
        if let Ok(mut guard) = self.readers.lock() {
            let _ = guard.take();
        }
    }

    /// Read `[offset .. offset + limit)` lines directly into a single UTF-8 NDJSON byte buffer
    /// without intermediate `Vec<String>` allocations.
    pub fn read_slice_bytes(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        if limit == 0 || offset >= self.total_items {
            return Ok(Vec::new());
        }

        self.with_seeked_reader(offset, |reader| {
            let mut out = Vec::with_capacity(limit.min(256) * 128);
            for _ in 0..limit {
                let n = reader.read_until(b'\n', &mut out)?;
                if n == 0 {
                    break;
                }
                if !out.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
            Ok(out)
        })
    }

    /// Stream the ENTIRE NDJSON spill file to `writer` in O(1) memory as NDJSON, JSON array,
    /// flattened CSV (honoring `opts.csv_formula_guard`), or dialect-quoted SQL `INSERT`
    /// statements (honoring `opts.table_name` and `opts.dialect`).
    pub fn export_to_writer<W: Write>(
        &self,
        format: ExportFormat,
        opts: &ExportOptions,
        writer: &mut W,
        cancel: &CancellationToken,
    ) -> CairnResult<ExportSummary> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let mut cw = CountingWriter::new(writer);
        let mut rows_exported: u64 = 0;

        match format {
            ExportFormat::Ndjson => {
                let mut reader = BufReader::new(File::open(&self.data_path)?);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if rows_exported % 256 == 0 && cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty() {
                        cw.write_all(trimmed.as_bytes())?;
                        cw.write_all(b"\n")?;
                        rows_exported = rows_exported.saturating_add(1);
                    }
                    line.clear();
                }
            }
            ExportFormat::Json => {
                cw.write_all(b"[")?;
                let mut reader = BufReader::new(File::open(&self.data_path)?);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if rows_exported % 256 == 0 && cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty() {
                        if rows_exported > 0 {
                            cw.write_all(b",\n")?;
                        } else {
                            cw.write_all(b"\n")?;
                        }
                        cw.write_all(trimmed.as_bytes())?;
                        rows_exported = rows_exported.saturating_add(1);
                    }
                    line.clear();
                }
                if rows_exported > 0 {
                    cw.write_all(b"\n]")?;
                } else {
                    cw.write_all(b"]")?;
                }
            }
            ExportFormat::Csv => {
                // Pass 1: discover union of top-level keys without buffering documents in RAM.
                let mut key_set = BTreeSet::new();
                let mut has_id = false;
                {
                    let mut reader = BufReader::new(File::open(&self.data_path)?);
                    let mut line = String::new();
                    let mut scanned: u64 = 0;
                    while reader.read_line(&mut line)? > 0 {
                        if scanned % 256 == 0 && cancel.is_cancelled() {
                            return Err(CairnError::Cancelled);
                        }
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            if let Ok(serde_json::Value::Object(map)) =
                                serde_json::from_str::<serde_json::Value>(trimmed)
                            {
                                for k in map.keys() {
                                    if k == "_id" {
                                        has_id = true;
                                    } else {
                                        key_set.insert(k.clone());
                                    }
                                }
                            } else {
                                key_set.insert("document".to_string());
                            }
                            scanned = scanned.saturating_add(1);
                        }
                        line.clear();
                    }
                }

                let mut columns = Vec::with_capacity(key_set.len() + usize::from(has_id));
                if has_id {
                    columns.push("_id".to_string());
                }
                columns.extend(key_set);

                if !columns.is_empty() {
                    for (idx, col) in columns.iter().enumerate() {
                        if idx > 0 {
                            cw.write_all(b",")?;
                        }
                        write_csv_cell(&mut cw, Some(col), opts.csv_formula_guard)?;
                    }
                    cw.write_all(b"\n")?;
                }

                // Pass 2: stream CSV rows.
                let mut reader = BufReader::new(File::open(&self.data_path)?);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if rows_exported % 256 == 0 && cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        let parsed: serde_json::Value = serde_json::from_str(trimmed)
                            .unwrap_or_else(|_| serde_json::Value::String(trimmed.to_string()));
                        for (idx, col) in columns.iter().enumerate() {
                            if idx > 0 {
                                cw.write_all(b",")?;
                            }
                            let cell_opt = match &parsed {
                                serde_json::Value::Object(map) => {
                                    map.get(col).and_then(json_value_to_csv_cell)
                                }
                                other if col == "document" => json_value_to_csv_cell(other),
                                _ => None,
                            };
                            write_csv_cell(&mut cw, cell_opt.as_deref(), opts.csv_formula_guard)?;
                        }
                        cw.write_all(b"\n")?;
                        rows_exported = rows_exported.saturating_add(1);
                    }
                    line.clear();
                }
            }
            ExportFormat::Sql => {
                let dialect = opts.dialect.unwrap_or(SqlDialect::Ansi);
                let table_ident = quote_sql_identifier(
                    opts.table_name.as_deref().unwrap_or("documents"),
                    dialect,
                );
                let col_ident = quote_sql_identifier("document", dialect);
                let prefix = format!("INSERT INTO {table_ident} ({col_ident}) VALUES (");

                let mut reader = BufReader::new(File::open(&self.data_path)?);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if rows_exported % 256 == 0 && cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        let lit = format_sql_literal(Some(trimmed), dialect);
                        cw.write_all(prefix.as_bytes())?;
                        cw.write_all(lit.as_bytes())?;
                        cw.write_all(b");\n")?;
                        rows_exported = rows_exported.saturating_add(1);
                    }
                    line.clear();
                }
            }
        }

        cw.flush()?;
        Ok(ExportSummary {
            rows_exported,
            bytes_written: cw.bytes_written,
        })
    }
}

impl Drop for NdjsonPageHandle {
    fn drop(&mut self) {
        // Explicitly release cached file handles BEFORE removing files (required on Windows).
        if let Ok(mut guard) = self.readers.lock() {
            let _ = guard.take();
        }
        let _ = fs::remove_file(&self.data_path);
        let _ = fs::remove_file(&self.index_path);
    }
}

struct CountingWriter<'a, W: Write> {
    inner: &'a mut W,
    bytes_written: u64,
}

impl<'a, W: Write> CountingWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            bytes_written: 0,
        }
    }
}

impl<W: Write> Write for CountingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes_written = self.bytes_written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn encode_hex_prefixed(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("0x");
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn arrow_cell_to_text(array: &dyn Array, row_idx: usize) -> Option<String> {
    if array.is_null(row_idx) {
        return None;
    }
    match array.data_type() {
        DataType::Null => None,
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Int8 => array
            .as_any()
            .downcast_ref::<Int8Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Int16 => array
            .as_any()
            .downcast_ref::<Int16Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Int32 => array
            .as_any()
            .downcast_ref::<Int32Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Int64 => array
            .as_any()
            .downcast_ref::<Int64Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::UInt8 => array
            .as_any()
            .downcast_ref::<UInt8Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::UInt16 => array
            .as_any()
            .downcast_ref::<UInt16Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::UInt32 => array
            .as_any()
            .downcast_ref::<UInt32Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::UInt64 => array
            .as_any()
            .downcast_ref::<UInt64Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Float32 => array
            .as_any()
            .downcast_ref::<Float32Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Float64 => array
            .as_any()
            .downcast_ref::<Float64Array>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::LargeUtf8 => array
            .as_any()
            .downcast_ref::<LargeStringArray>()
            .map(|a| a.value(row_idx).to_string()),
        DataType::Binary => array
            .as_any()
            .downcast_ref::<BinaryArray>()
            .map(|a| encode_hex_prefixed(a.value(row_idx))),
        DataType::LargeBinary => array
            .as_any()
            .downcast_ref::<LargeBinaryArray>()
            .map(|a| encode_hex_prefixed(a.value(row_idx))),
        _ => Some(format!("<{:?}>", array.data_type())),
    }
}

fn write_arrow_cell_json<W: Write>(
    writer: &mut W,
    array: &dyn Array,
    row_idx: usize,
) -> CairnResult<()> {
    if array.is_null(row_idx) {
        writer.write_all(b"null")?;
        return Ok(());
    }
    match array.data_type() {
        DataType::Null => writer.write_all(b"null")?,
        DataType::Boolean => {
            if let Some(a) = array.as_any().downcast_ref::<BooleanArray>() {
                writer.write_all(if a.value(row_idx) { b"true" } else { b"false" })?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Int8 => {
            if let Some(a) = array.as_any().downcast_ref::<Int8Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Int16 => {
            if let Some(a) = array.as_any().downcast_ref::<Int16Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Int32 => {
            if let Some(a) = array.as_any().downcast_ref::<Int32Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Int64 => {
            if let Some(a) = array.as_any().downcast_ref::<Int64Array>() {
                let v = a.value(row_idx);
                // Preserve exact BigInt precision beyond IEEE-754 safe integer range.
                if v.unsigned_abs() > JS_MAX_SAFE_INTEGER {
                    write!(writer, "\"{v}\"")?;
                } else {
                    write!(writer, "{v}")?;
                }
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::UInt8 => {
            if let Some(a) = array.as_any().downcast_ref::<UInt8Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::UInt16 => {
            if let Some(a) = array.as_any().downcast_ref::<UInt16Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::UInt32 => {
            if let Some(a) = array.as_any().downcast_ref::<UInt32Array>() {
                write!(writer, "{}", a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::UInt64 => {
            if let Some(a) = array.as_any().downcast_ref::<UInt64Array>() {
                let v = a.value(row_idx);
                if v > JS_MAX_SAFE_INTEGER {
                    write!(writer, "\"{v}\"")?;
                } else {
                    write!(writer, "{v}")?;
                }
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Float32 => {
            if let Some(a) = array.as_any().downcast_ref::<Float32Array>() {
                let v = f64::from(a.value(row_idx));
                if v.is_finite() {
                    serde_json::to_writer(&mut *writer, &v)?;
                } else {
                    serde_json::to_writer(&mut *writer, &v.to_string())?;
                }
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Float64 => {
            if let Some(a) = array.as_any().downcast_ref::<Float64Array>() {
                let v = a.value(row_idx);
                if v.is_finite() {
                    serde_json::to_writer(&mut *writer, &v)?;
                } else {
                    serde_json::to_writer(&mut *writer, &v.to_string())?;
                }
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::Utf8 => {
            if let Some(a) = array.as_any().downcast_ref::<StringArray>() {
                serde_json::to_writer(&mut *writer, a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        DataType::LargeUtf8 => {
            if let Some(a) = array.as_any().downcast_ref::<LargeStringArray>() {
                serde_json::to_writer(&mut *writer, a.value(row_idx))?;
            } else {
                writer.write_all(b"null")?;
            }
        }
        _ => match arrow_cell_to_text(array, row_idx) {
            Some(text) => serde_json::to_writer(&mut *writer, &text)?,
            None => writer.write_all(b"null")?,
        },
    }
    Ok(())
}

fn arrow_cell_to_sql_literal(array: &dyn Array, row_idx: usize, dialect: SqlDialect) -> String {
    if array.is_null(row_idx) {
        return "NULL".to_string();
    }
    match array.data_type() {
        DataType::Null => "NULL".to_string(),
        DataType::Boolean => array.as_any().downcast_ref::<BooleanArray>().map_or_else(
            || "NULL".to_string(),
            |a| {
                let v = a.value(row_idx);
                if dialect == SqlDialect::TSql {
                    if v {
                        "1".to_string()
                    } else {
                        "0".to_string()
                    }
                } else if v {
                    "TRUE".to_string()
                } else {
                    "FALSE".to_string()
                }
            },
        ),
        DataType::Int8
        | DataType::Int16
        | DataType::Int32
        | DataType::Int64
        | DataType::UInt8
        | DataType::UInt16
        | DataType::UInt32
        | DataType::UInt64 => {
            arrow_cell_to_text(array, row_idx).unwrap_or_else(|| "NULL".to_string())
        }
        DataType::Float32 => array.as_any().downcast_ref::<Float32Array>().map_or_else(
            || "NULL".to_string(),
            |a| {
                let v = a.value(row_idx);
                if v.is_finite() {
                    v.to_string()
                } else {
                    format_sql_literal(Some(&v.to_string()), dialect)
                }
            },
        ),
        DataType::Float64 => array.as_any().downcast_ref::<Float64Array>().map_or_else(
            || "NULL".to_string(),
            |a| {
                let v = a.value(row_idx);
                if v.is_finite() {
                    v.to_string()
                } else {
                    format_sql_literal(Some(&v.to_string()), dialect)
                }
            },
        ),
        _ => {
            let text = arrow_cell_to_text(array, row_idx);
            format_sql_literal(text.as_deref(), dialect)
        }
    }
}

fn write_arrow_row_json<W: Write>(
    writer: &mut W,
    batch: &RecordBatch,
    col_names: &[&str],
    row_idx: usize,
) -> CairnResult<()> {
    writer.write_all(b"{")?;
    for (col_idx, &name) in col_names.iter().enumerate() {
        if col_idx > 0 {
            writer.write_all(b",")?;
        }
        serde_json::to_writer(&mut *writer, name)?;
        writer.write_all(b":")?;
        write_arrow_cell_json(&mut *writer, batch.column(col_idx).as_ref(), row_idx)?;
    }
    writer.write_all(b"}")?;
    Ok(())
}

/// Returns `true` when a CSV/TSV cell begins with a spreadsheet formula trigger (`=`, `+`, `-`,
/// `@`, `\t`, `\r`, `\n`) or when its leading-whitespace-trimmed value begins with `=`, `+`, `-`, `@`.
pub fn needs_csv_formula_guard(raw: &str) -> bool {
    if raw
        .bytes()
        .next()
        .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r' | b'\n'))
    {
        return true;
    }
    raw.trim_start()
        .bytes()
        .next()
        .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@'))
}

fn write_csv_cell<W: Write>(
    writer: &mut W,
    value: Option<&str>,
    formula_guard: bool,
) -> std::io::Result<()> {
    let Some(raw) = value else {
        return Ok(());
    };
    let guarded: Cow<'_, str> = if formula_guard && needs_csv_formula_guard(raw) {
        Cow::Owned(format!("'{raw}"))
    } else {
        Cow::Borrowed(raw)
    };

    if guarded.contains([',', '"', '\n', '\r']) {
        writer.write_all(b"\"")?;
        for (idx, part) in guarded.split('"').enumerate() {
            if idx > 0 {
                writer.write_all(b"\"\"")?;
            }
            writer.write_all(part.as_bytes())?;
        }
        writer.write_all(b"\"")
    } else {
        writer.write_all(guarded.as_bytes())
    }
}

fn json_value_to_csv_cell(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => Some(val.to_string()),
    }
}
