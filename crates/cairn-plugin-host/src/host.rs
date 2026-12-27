//! Out-of-process Sidecar host implementing `DataSourceDriver` and `RelationalDriver`.
//!
//! Guarantees:
//! - Bounded backpressure channel (`mpsc::channel(16)`) with concurrent Arrow disk spilling
//!   so large result sets maintain O(1) bounded memory.
//! - Cooperative cancellation racing `ctx.cancel` against in-flight RPCs and notifying `driver.cancel`.
//! - Zero leaked `pending_rpc` entries on timeout or cancellation.
//! - Preserves Arrow column schema on 0-row result sets.
//! - Retains a 32-line redacted stderr ring buffer for `SidecarCrashed` diagnostics.
//! - Deterministic background task abort on `Drop` and `CREATE_NO_WINDOW` on Windows.

use std::collections::{HashMap, VecDeque};
use std::fs::{File, Metadata};
use std::io::{Cursor, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use arrow_ipc::reader::StreamReader;
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::driver::TableInfoSummary;
use cairn_core::{
    default_spill_dir, is_symlink_or_reparse_point, parse_spanner_explain_json, ArrowPageHandle,
    ArrowPageWriter, CairnError, CairnResult, ColumnSummary, DataSourceDriver, EngineId,
    ExecutionContext, ExplainPlanResult, HealthStatus, Paradigm, Redactor, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SqlDialect,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::manifest::{verify_plugin_manifest, PluginManifest};
use crate::protocol::{
    decode_arrow_frame_payload, read_frame, write_frame, FrameType, JsonRpcRequest, JsonRpcResponse,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const CONTROL_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const QUERY_RPC_TIMEOUT: Duration = Duration::from_secs(300);
const ARROW_STREAM_CHANNEL_CAPACITY: usize = 16;
const MAX_STDERR_RING_LINES: usize = 32;

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<CairnResult<serde_json::Value>>>>>;
type StreamMap = Arc<Mutex<HashMap<Uuid, mpsc::Sender<Vec<u8>>>>>;
type StderrRing = Arc<StdMutex<VecDeque<String>>>;

#[derive(Debug, Deserialize)]
struct ExecuteRpcResult {
    is_result_set: bool,
    #[serde(default)]
    columns: Vec<ColumnSummary>,
    #[serde(default)]
    rows_affected: u64,
}

fn arrow_data_type_from_summary(data_type: &str) -> DataType {
    let upper = data_type.trim().to_ascii_uppercase();
    if upper == "INT64" || upper == "BIGINT" || upper == "INTEGER" {
        DataType::Int64
    } else if upper == "INT32" || upper == "INT" || upper == "SMALLINT" {
        DataType::Int32
    } else if upper == "UINT64" {
        DataType::UInt64
    } else if upper == "FLOAT32" {
        DataType::Float32
    } else if upper == "FLOAT64" || upper == "DOUBLE" || upper == "REAL" || upper == "FLOAT" {
        DataType::Float64
    } else if upper == "BOOL" || upper == "BOOLEAN" {
        DataType::Boolean
    } else if upper == "BYTES" || upper == "BINARY" || upper == "BYTEA" || upper == "BLOB" {
        DataType::Binary
    } else {
        DataType::Utf8
    }
}

/// Safe minimal environment variable allowlist passed to sidecar subprocesses after `env_clear()`.
const SIDECAR_BASE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TZ",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "SPANNER_EMULATOR_HOST",
];

/// Network proxy env vars forwarded ONLY when Air-Gapped mode is disabled.
const SIDECAR_PROXY_ENV_ALLOWLIST: &[&str] =
    &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];

fn is_allowed_sidecar_env_key(key: &str, air_gapped: bool) -> bool {
    if SIDECAR_BASE_ENV_ALLOWLIST
        .iter()
        .any(|allowed| key.eq_ignore_ascii_case(allowed))
    {
        return true;
    }
    if !air_gapped
        && SIDECAR_PROXY_ENV_ALLOWLIST
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
    {
        return true;
    }
    false
}

fn filter_sidecar_env<I>(vars: I, air_gapped: bool) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (String, String)>,
{
    vars.into_iter()
        .filter(|(k, _)| is_allowed_sidecar_env_key(k, air_gapped))
        .collect()
}

fn collect_sidecar_env(air_gapped: bool) -> Vec<(String, String)> {
    filter_sidecar_env(std::env::vars(), air_gapped)
}

/// Snapshot of a verified regular non-symlink binary's filesystem identity used to detect
/// TOCTOU substitution around subprocess spawn without requiring `unsafe`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerifiedBinaryIdentity {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl VerifiedBinaryIdentity {
    fn from_metadata(meta: &Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
            }
        }
    }
}

fn read_verified_regular_metadata(path: &Path, label: &str) -> CairnResult<Metadata> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            CairnError::not_found(format!("{label} not found at `{}`", path.display()))
        } else {
            CairnError::io(e)
        }
    })?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(CairnError::policy_denied(format!(
            "{label} `{}` must not be a symbolic link or directory junction",
            path.display()
        )));
    }
    if !meta.file_type().is_file() {
        return Err(CairnError::not_found(format!(
            "{label} at `{}` is not a regular file",
            path.display()
        )));
    }
    Ok(meta)
}

fn verify_and_snapshot_sidecar_binary(
    manifest: &PluginManifest,
    air_gapped: bool,
) -> CairnResult<VerifiedBinaryIdentity> {
    verify_plugin_manifest(manifest, air_gapped)?;

    let label = format!("sidecar plugin `{}` binary", manifest.plugin_id);
    let pre_meta = read_verified_regular_metadata(&manifest.binary_path, &label)?;
    let expected_id = VerifiedBinaryIdentity::from_metadata(&pre_meta);

    let mut file = File::open(&manifest.binary_path).map_err(CairnError::io)?;
    let fd_meta = file.metadata().map_err(CairnError::io)?;
    if !fd_meta.file_type().is_file()
        || VerifiedBinaryIdentity::from_metadata(&fd_meta) != expected_id
    {
        return Err(CairnError::policy_denied(format!(
            "sidecar plugin `{}` binary identity changed while opening for verification",
            manifest.plugin_id
        )));
    }

    if let Some(expected_sha) = manifest.expected_sha256.as_deref() {
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 16_384];
        loop {
            let n = file.read(&mut buf).map_err(CairnError::io)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let digest = hasher.finalize();
        let mut actual_hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut actual_hex, "{b:02x}");
        }
        if !actual_hex.eq_ignore_ascii_case(expected_sha.trim()) {
            return Err(CairnError::policy_denied(format!(
                "sidecar plugin `{}` SHA-256 mismatch (expected {}, got {actual_hex})",
                manifest.plugin_id,
                expected_sha.trim()
            )));
        }
    }

    verify_binary_identity_unchanged(&manifest.binary_path, &manifest.plugin_id, &expected_id)?;
    Ok(expected_id)
}

fn verify_binary_identity_unchanged(
    path: &Path,
    plugin_id: &str,
    expected: &VerifiedBinaryIdentity,
) -> CairnResult<()> {
    let label = format!("sidecar plugin `{plugin_id}` binary");
    let current_meta = read_verified_regular_metadata(path, &label)?;
    let current_id = VerifiedBinaryIdentity::from_metadata(&current_meta);
    if &current_id != expected {
        return Err(CairnError::policy_denied(format!(
            "sidecar plugin `{plugin_id}` binary changed on disk after verification"
        )));
    }
    Ok(())
}

fn schema_from_column_summaries(columns: &[ColumnSummary]) -> Arc<Schema> {
    let fields: Vec<Field> = columns
        .iter()
        .map(|col| {
            Field::new(
                &col.name,
                arrow_data_type_from_summary(&col.data_type),
                col.nullable,
            )
        })
        .collect();
    Arc::new(Schema::new(fields))
}

fn format_stderr_tail(ring: &StderrRing) -> String {
    let Ok(guard) = ring.lock() else {
        return String::new();
    };
    if guard.is_empty() {
        return String::new();
    }
    let joined = guard.iter().cloned().collect::<Vec<_>>().join(" | ");
    format!(" (stderr: {joined})")
}

/// RAII guard ensuring `arrow_streams` entries and the concurrent `spill_task` are
/// deterministically cleaned up even if `SidecarDriver::execute_query`'s Future is dropped early.
struct SidecarStreamGuard {
    request_id: Uuid,
    arrow_streams: StreamMap,
    spill_abort: tokio::task::AbortHandle,
    stream_removed: bool,
    task_finished: bool,
}

impl SidecarStreamGuard {
    fn new(
        request_id: Uuid,
        arrow_streams: StreamMap,
        spill_abort: tokio::task::AbortHandle,
    ) -> Self {
        Self {
            request_id,
            arrow_streams,
            spill_abort,
            stream_removed: false,
            task_finished: false,
        }
    }

    fn mark_stream_removed(&mut self) {
        self.stream_removed = true;
    }

    fn mark_task_finished(&mut self) {
        self.task_finished = true;
    }
}

impl Drop for SidecarStreamGuard {
    fn drop(&mut self) {
        if !self.task_finished {
            self.spill_abort.abort();
        }
        if !self.stream_removed {
            let streams = Arc::clone(&self.arrow_streams);
            let req_id = self.request_id;
            let removed = if let Ok(mut map) = streams.try_lock() {
                map.remove(&req_id);
                true
            } else {
                false
            };
            if !removed {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let mut map = streams.lock().await;
                        map.remove(&req_id);
                    });
                }
            }
        }
    }
}

/// Crash-isolated Sidecar plugin driver communicating via `CRNP` JSON-RPC 2.0 + Arrow IPC over stdio.
pub struct SidecarDriver {
    plugin_id: String,
    engine: EngineId,
    dialect: SqlDialect,
    stdin: Arc<Mutex<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    pending_rpc: PendingMap,
    arrow_streams: StreamMap,
    stderr_ring: StderrRing,
    next_id: AtomicU64,
    crashed: Arc<AtomicBool>,
    spill_dir: PathBuf,
    reader_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    stderr_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl SidecarDriver {
    /// Verify manifest, spawn Sidecar child process, execute `plugin.handshake`, and call `driver.connect`.
    pub async fn spawn_and_connect(
        manifest: PluginManifest,
        air_gapped: bool,
        connect_params: serde_json::Value,
        dialect: SqlDialect,
        spill_dir: Option<PathBuf>,
    ) -> CairnResult<Self> {
        let (manifest, verified_id) = tokio::task::spawn_blocking(move || {
            let id = verify_and_snapshot_sidecar_binary(&manifest, air_gapped)?;
            Ok::<(PluginManifest, VerifiedBinaryIdentity), CairnError>((manifest, id))
        })
        .await
        .map_err(|e| CairnError::internal(format!("manifest verification task panicked: {e}")))??;

        let mut cmd = Command::new(&manifest.binary_path);
        cmd.env_clear();
        for (k, v) in collect_sidecar_env(air_gapped) {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW prevents transient console window flash on Windows desktop builds.
            cmd.creation_flags(0x0800_0000);
        }

        verify_binary_identity_unchanged(&manifest.binary_path, &manifest.plugin_id, &verified_id)?;

        let mut child = cmd.spawn().map_err(|e| {
            CairnError::sidecar_crashed(format!(
                "failed to spawn sidecar `{}`: {e}",
                manifest.plugin_id
            ))
        })?;

        if let Err(err) = verify_binary_identity_unchanged(
            &manifest.binary_path,
            &manifest.plugin_id,
            &verified_id,
        ) {
            let _ = child.kill().await;
            return Err(err);
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CairnError::sidecar_crashed("sidecar stdin unavailable"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| CairnError::sidecar_crashed("sidecar stdout unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| CairnError::sidecar_crashed("sidecar stderr unavailable"))?;

        let pending_rpc: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let arrow_streams: StreamMap = Arc::new(Mutex::new(HashMap::new()));
        let stderr_ring: StderrRing = Arc::new(StdMutex::new(VecDeque::with_capacity(
            MAX_STDERR_RING_LINES,
        )));
        let crashed = Arc::new(AtomicBool::new(false));

        // Redacted stderr ring buffer drain task (prevents pipe deadlocks & credential leaks).
        let stderr_ring_writer = Arc::clone(&stderr_ring);
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let redacted = Redactor::redact(&line);
                if let Ok(mut ring) = stderr_ring_writer.lock() {
                    if ring.len() >= MAX_STDERR_RING_LINES {
                        ring.pop_front();
                    }
                    ring.push_back(redacted);
                }
            }
        });

        let pending_loop = Arc::clone(&pending_rpc);
        let streams_loop = Arc::clone(&arrow_streams);
        let crashed_loop = Arc::clone(&crashed);
        let stderr_ring_reader = Arc::clone(&stderr_ring);
        let plugin_label = manifest.plugin_id.clone();

        let reader_task = tokio::spawn(async move {
            loop {
                match read_frame(&mut stdout).await {
                    Ok(Some(frame)) => match frame.frame_type {
                        FrameType::JsonRpc => {
                            let parsed: Result<JsonRpcResponse, _> =
                                serde_json::from_slice(&frame.payload);
                            if let Ok(resp) = parsed {
                                let sender = {
                                    let mut map = pending_loop.lock().await;
                                    map.remove(&resp.id)
                                };
                                if let Some(tx) = sender {
                                    let outcome = match (resp.result, resp.error) {
                                        (_, Some(err)) => {
                                            Err(map_rpc_error(err.code, &err.message))
                                        }
                                        (Some(val), None) => Ok(val),
                                        (None, None) => Ok(serde_json::Value::Null),
                                    };
                                    let _ = tx.send(outcome);
                                }
                            }
                        }
                        FrameType::ArrowIpc => {
                            if let Ok((req_id, arrow_bytes)) =
                                decode_arrow_frame_payload(&frame.payload)
                            {
                                // Clone bounded Sender before releasing lock so backpressure never deadlocks.
                                let tx_opt = {
                                    let map = streams_loop.lock().await;
                                    map.get(&req_id).cloned()
                                };
                                if let Some(tx) = tx_opt {
                                    let _ = tx.send(arrow_bytes.to_vec()).await;
                                }
                            }
                        }
                    },
                    Ok(None) => {
                        crashed_loop.store(true, Ordering::SeqCst);
                        let tail = format_stderr_tail(&stderr_ring_reader);
                        let mut pending = pending_loop.lock().await;
                        for (_, tx) in pending.drain() {
                            let _ = tx.send(Err(CairnError::sidecar_crashed(format!(
                                "sidecar plugin `{plugin_label}` terminated unexpectedly{tail}"
                            ))));
                        }
                        let mut streams = streams_loop.lock().await;
                        streams.clear();
                        break;
                    }
                    Err(err) => {
                        crashed_loop.store(true, Ordering::SeqCst);
                        let tail = format_stderr_tail(&stderr_ring_reader);
                        let mut pending = pending_loop.lock().await;
                        for (_, tx) in pending.drain() {
                            let _ = tx.send(Err(CairnError::sidecar_crashed(format!(
                                "sidecar plugin `{plugin_label}` framing error: {err}{tail}"
                            ))));
                        }
                        let mut streams = streams_loop.lock().await;
                        streams.clear();
                        break;
                    }
                }
            }
        });

        let driver = Self {
            plugin_id: manifest.plugin_id,
            engine: manifest.engine,
            dialect,
            stdin: Arc::new(Mutex::new(stdin)),
            child: Arc::new(Mutex::new(child)),
            pending_rpc,
            arrow_streams,
            stderr_ring,
            next_id: AtomicU64::new(1),
            crashed,
            spill_dir: spill_dir.unwrap_or_else(default_spill_dir),
            reader_task: StdMutex::new(Some(reader_task)),
            stderr_task: StdMutex::new(Some(stderr_task)),
        };

        let _handshake = driver
            .rpc_call(
                "plugin.handshake",
                serde_json::json!({ "protocolVersion": 1 }),
            )
            .await?;
        let _connected = driver.rpc_call("driver.connect", connect_params).await?;

        Ok(driver)
    }

    pub fn is_crashed(&self) -> bool {
        self.crashed.load(Ordering::SeqCst)
    }

    /// Snapshot of recent redacted stderr lines emitted by the sidecar process.
    pub fn recent_stderr_lines(&self) -> Vec<String> {
        self.stderr_ring
            .lock()
            .map(|r| r.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Force-kill the child process (used for testing crash isolation or emergency teardown).
    pub async fn terminate_child(&self) {
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
    }

    /// Fetch DDL for a table via `relational.table_ddl` RPC.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        self.fetch_table_ddl_with_cancel(namespace, table, None)
            .await
    }

    async fn fetch_table_ddl_with_cancel(
        &self,
        namespace: Option<&str>,
        table: &str,
        cancel: Option<&CancellationToken>,
    ) -> CairnResult<String> {
        let val = self
            .rpc_call_with_options(
                "relational.table_ddl",
                serde_json::json!({
                    "namespace": namespace,
                    "table": table,
                }),
                CONTROL_RPC_TIMEOUT,
                cancel,
                None,
            )
            .await?;
        val.get("ddl")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| CairnError::not_found(format!("DDL not available for `{table}`")))
    }

    /// Dynamically toggle Read-Only mode on the sidecar via `driver.set_read_only`.
    pub async fn apply_read_only(&self, read_only: bool) -> CairnResult<()> {
        let _ = self
            .rpc_call(
                "driver.set_read_only",
                serde_json::json!({ "readOnly": read_only }),
            )
            .await?;
        Ok(())
    }

    /// Execute structured EXPLAIN (`PLAN` or `PROFILE`) via sidecar `relational.explain` RPC.
    pub async fn fetch_explain_plan_json(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        analyze: bool,
    ) -> CairnResult<serde_json::Value> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        self.rpc_call_with_options(
            "relational.explain",
            serde_json::json!({
                "requestId": ctx.request_id.to_string(),
                "sql": sql,
                "analyze": analyze,
                "readOnly": ctx.read_only,
            }),
            QUERY_RPC_TIMEOUT,
            Some(&ctx.cancel),
            Some(ctx.request_id),
        )
        .await
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> CairnResult<serde_json::Value> {
        self.rpc_call_with_options(method, params, CONTROL_RPC_TIMEOUT, None, None)
            .await
    }

    async fn rpc_call_with_options(
        &self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
        cancel_request_id: Option<Uuid>,
    ) -> CairnResult<serde_json::Value> {
        if self.is_crashed() {
            let tail = format_stderr_tail(&self.stderr_ring);
            return Err(CairnError::sidecar_crashed(format!(
                "sidecar plugin `{}` is no longer running{tail}",
                self.plugin_id
            )));
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(CairnError::Cancelled);
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest::call(id, method, params);
        let bytes = serde_json::to_vec(&req)?;

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending_rpc.lock().await;
            map.insert(id, tx);
        }

        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = write_frame(&mut *stdin, FrameType::JsonRpc, &bytes).await {
                self.crashed.store(true, Ordering::SeqCst);
                let mut map = self.pending_rpc.lock().await;
                map.remove(&id);
                let tail = format_stderr_tail(&self.stderr_ring);
                return Err(CairnError::sidecar_crashed(format!(
                    "failed writing RPC `{method}` to sidecar `{}`: {err}{tail}",
                    self.plugin_id
                )));
            }
        }

        let wait_fut = tokio::time::timeout(timeout, rx);

        let waited = if let Some(cancel_tok) = cancel {
            tokio::select! {
                res = wait_fut => Some(res),
                () = cancel_tok.cancelled() => {
                    {
                        let mut map = self.pending_rpc.lock().await;
                        map.remove(&id);
                    }
                    if let Some(req_id) = cancel_request_id {
                        let _ = self.cancel_query(req_id).await;
                    }
                    None
                }
            }
        } else {
            Some(wait_fut.await)
        };

        let Some(timeout_res) = waited else {
            return Err(CairnError::Cancelled);
        };

        match timeout_res {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                let tail = format_stderr_tail(&self.stderr_ring);
                Err(CairnError::sidecar_crashed(format!(
                    "sidecar plugin `{}` closed channel during `{method}`{tail}",
                    self.plugin_id
                )))
            }
            Err(_) => {
                {
                    let mut map = self.pending_rpc.lock().await;
                    map.remove(&id);
                }
                if let Some(req_id) = cancel_request_id {
                    let _ = self.cancel_query(req_id).await;
                }
                Err(CairnError::timeout(format!(
                    "sidecar RPC `{method}` timed out after {}s",
                    timeout.as_secs()
                )))
            }
        }
    }

    async fn rpc_notify(&self, method: &str, params: serde_json::Value) -> CairnResult<()> {
        if self.is_crashed() {
            return Ok(());
        }
        let req = JsonRpcRequest::notification(method, params);
        let bytes = serde_json::to_vec(&req)?;
        let mut stdin = self.stdin.lock().await;
        let _ = write_frame(&mut *stdin, FrameType::JsonRpc, &bytes).await;
        Ok(())
    }

    fn abort_background_tasks(&self) {
        if let Some(t) = self.reader_task.lock().ok().and_then(|mut g| g.take()) {
            t.abort();
        }
        if let Some(t) = self.stderr_task.lock().ok().and_then(|mut g| g.take()) {
            t.abort();
        }
    }
}

impl Drop for SidecarDriver {
    fn drop(&mut self) {
        self.abort_background_tasks();
    }
}

fn map_rpc_error(code: i64, msg: &str) -> CairnError {
    match code {
        -32001 => CairnError::read_only_violation(msg),
        -32002 => CairnError::Cancelled,
        -32003 => CairnError::auth_failed(msg),
        -32004 => CairnError::not_found(msg),
        -32602 => CairnError::invalid_input(msg),
        _ => CairnError::protocol(msg),
    }
}

#[async_trait]
impl DataSourceDriver for SidecarDriver {
    fn engine_id(&self) -> EngineId {
        self.engine
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let val = self
            .rpc_call_with_options(
                "driver.ping",
                serde_json::json!({}),
                CONTROL_RPC_TIMEOUT,
                Some(&ctx.cancel),
                None,
            )
            .await?;
        Ok(serde_json::from_value(val)?)
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let _ = self
            .rpc_call_with_options(
                "driver.disconnect",
                serde_json::json!({}),
                Duration::from_secs(5),
                None,
                None,
            )
            .await;
        self.terminate_child().await;
        self.abort_background_tasks();
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for SidecarDriver {
    fn dialect(&self) -> SqlDialect {
        self.dialect
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let val = self
            .rpc_call_with_options(
                "relational.introspect",
                serde_json::json!({}),
                CONTROL_RPC_TIMEOUT,
                Some(&ctx.cancel),
                None,
            )
            .await?;
        Ok(serde_json::from_value(val)?)
    }

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let request_id = ctx.request_id;
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(ARROW_STREAM_CHANNEL_CAPACITY);
        {
            let mut streams = self.arrow_streams.lock().await;
            streams.insert(request_id, tx);
        }

        // Concurrent spill task writes incoming 0x02 Arrow IPC chunks directly to 0600 disk files
        // as they arrive, keeping resident RAM strictly bounded.
        let spill_dir = self.spill_dir.clone();
        let spill_cancel = ctx.cancel.clone();
        let spill_task: tokio::task::JoinHandle<CairnResult<Option<ArrowPageHandle>>> =
            tokio::spawn(async move {
                let mut writer_opt: Option<ArrowPageWriter> = None;
                while let Some(chunk_bytes) = rx.recv().await {
                    if spill_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if chunk_bytes.is_empty() {
                        continue;
                    }
                    let spill_dir_clone = spill_dir.clone();
                    let existing_writer = writer_opt.take();
                    let updated_writer =
                        tokio::task::spawn_blocking(move || -> CairnResult<ArrowPageWriter> {
                            let reader = StreamReader::try_new(Cursor::new(chunk_bytes), None)?;
                            let schema = reader.schema();
                            let mut writer = match existing_writer {
                                Some(w) => w,
                                None => ArrowPageWriter::create(&spill_dir_clone, schema)?,
                            };
                            for batch_res in reader {
                                let batch = batch_res?;
                                writer.write_batch(&batch)?;
                            }
                            Ok(writer)
                        })
                        .await
                        .map_err(|e| {
                            CairnError::internal(format!("sidecar arrow spill task panicked: {e}"))
                        })??;
                    writer_opt = Some(updated_writer);
                }
                match writer_opt {
                    Some(w) => {
                        let finished = tokio::task::spawn_blocking(move || w.finish())
                            .await
                            .map_err(|e| {
                                CairnError::internal(format!(
                                    "sidecar arrow finish task panicked: {e}"
                                ))
                            })??;
                        Ok(Some(finished))
                    }
                    None => Ok(None),
                }
            });

        let mut stream_guard = SidecarStreamGuard::new(
            request_id,
            Arc::clone(&self.arrow_streams),
            spill_task.abort_handle(),
        );

        let started = Instant::now();
        let rpc_res = self
            .rpc_call_with_options(
                "relational.execute",
                serde_json::json!({
                    "requestId": request_id.to_string(),
                    "sql": sql,
                    "readOnly": ctx.read_only,
                }),
                QUERY_RPC_TIMEOUT,
                Some(&ctx.cancel),
                Some(request_id),
            )
            .await;

        // Dropping tx from arrow_streams closes rx cleanly so spill_task finishes.
        {
            let mut streams = self.arrow_streams.lock().await;
            streams.remove(&request_id);
        }
        stream_guard.mark_stream_removed();

        let result_val = match rpc_res {
            Ok(v) => v,
            Err(err) => {
                spill_task.abort();
                let _ = spill_task.await;
                stream_guard.mark_task_finished();
                return Err(err);
            }
        };

        let parsed: ExecuteRpcResult = match serde_json::from_value(result_val) {
            Ok(p) => p,
            Err(e) => {
                spill_task.abort();
                let _ = spill_task.await;
                stream_guard.mark_task_finished();
                return Err(e.into());
            }
        };

        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if !parsed.is_result_set {
            let _ = spill_task.await;
            stream_guard.mark_task_finished();
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: parsed.rows_affected,
                elapsed_ms,
            });
        }

        let maybe_handle = spill_task
            .await
            .map_err(|e| CairnError::internal(format!("sidecar spill task failed: {e}")))??;
        stream_guard.mark_task_finished();

        let handle: ArrowPageHandle = match maybe_handle {
            Some(h) => h,
            None => {
                // Preserve column schema even when 0 rows were returned by the sidecar.
                let empty_schema = schema_from_column_summaries(&parsed.columns);
                let spill_dir_empty = self.spill_dir.clone();
                tokio::task::spawn_blocking(move || {
                    ArrowPageWriter::create(&spill_dir_empty, empty_schema)?.finish()
                })
                .await
                .map_err(|e| {
                    CairnError::internal(format!("sidecar empty arrow spill task panicked: {e}"))
                })??
            }
        };

        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns: parsed.columns,
            elapsed_ms,
        })
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        self.rpc_notify(
            "driver.cancel",
            serde_json::json!({ "requestId": request_id.to_string() }),
        )
        .await
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        self.fetch_table_ddl_with_cancel(namespace, table, Some(&ctx.cancel))
            .await
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.apply_read_only(read_only).await
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        let plan_val = self.fetch_explain_plan_json(ctx, sql, analyze).await?;
        let raw_json = serde_json::to_string(&plan_val)?;
        parse_spanner_explain_json(&raw_json, self.dialect, analyze)
    }

    async fn get_table_info(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<TableInfoSummary> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let val = self
            .rpc_call_with_options(
                "relational.table_info",
                serde_json::json!({
                    "namespace": namespace,
                    "table": table,
                }),
                CONTROL_RPC_TIMEOUT,
                Some(&ctx.cancel),
                None,
            )
            .await?;
        Ok(serde_json::from_value(val)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::compute_file_sha256;
    use tempfile::tempdir;

    #[test]
    fn sidecar_env_filter_drops_secrets_and_gates_proxies_by_air_gap() {
        let parent_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("HOME".to_string(), "/home/dev".to_string()),
            ("SSL_CERT_FILE".to_string(), "/etc/ssl/cert.pem".to_string()),
            (
                "GOOGLE_APPLICATION_CREDENTIALS".to_string(),
                "/home/dev/adc.json".to_string(),
            ),
            (
                "SPANNER_EMULATOR_HOST".to_string(),
                "127.0.0.1:9010".to_string(),
            ),
            ("HTTP_PROXY".to_string(), "http://proxy:8080".to_string()),
            ("https_proxy".to_string(), "http://proxy:8443".to_string()),
            ("NO_PROXY".to_string(), "localhost".to_string()),
            // Secrets that MUST NEVER be forwarded
            (
                "AWS_SECRET_ACCESS_KEY".to_string(),
                "super-secret-aws".to_string(),
            ),
            (
                "DATABASE_URL".to_string(),
                "postgres://u:p@host/db".to_string(),
            ),
            ("GITHUB_TOKEN".to_string(), "ghp_secret".to_string()),
        ];

        let online_env = filter_sidecar_env(parent_env.clone(), false);
        let online_keys: Vec<&str> = online_env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(online_keys.contains(&"PATH"));
        assert!(online_keys.contains(&"HOME"));
        assert!(online_keys.contains(&"SSL_CERT_FILE"));
        assert!(online_keys.contains(&"GOOGLE_APPLICATION_CREDENTIALS"));
        assert!(online_keys.contains(&"SPANNER_EMULATOR_HOST"));
        assert!(online_keys.contains(&"HTTP_PROXY"));
        assert!(online_keys.contains(&"https_proxy"));
        assert!(online_keys.contains(&"NO_PROXY"));
        assert!(!online_keys.contains(&"AWS_SECRET_ACCESS_KEY"));
        assert!(!online_keys.contains(&"DATABASE_URL"));
        assert!(!online_keys.contains(&"GITHUB_TOKEN"));

        let air_gapped_env = filter_sidecar_env(parent_env, true);
        let ag_keys: Vec<&str> = air_gapped_env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(ag_keys.contains(&"PATH"));
        assert!(ag_keys.contains(&"SPANNER_EMULATOR_HOST"));
        assert!(!ag_keys.contains(&"HTTP_PROXY"));
        assert!(!ag_keys.contains(&"https_proxy"));
        assert!(!ag_keys.contains(&"NO_PROXY"));
        assert!(!ag_keys.contains(&"AWS_SECRET_ACCESS_KEY"));
    }

    #[test]
    fn binary_snapshot_detects_toctou_replacement_and_maps_float32() {
        assert_eq!(arrow_data_type_from_summary("FLOAT32"), DataType::Float32);
        assert_eq!(arrow_data_type_from_summary("FLOAT64"), DataType::Float64);

        let dir = tempdir().unwrap();
        let bin_path = dir.path().join("plugin-bin");
        std::fs::write(&bin_path, b"original-sidecar-binary").unwrap();
        let sha = compute_file_sha256(&bin_path).unwrap();

        let manifest = PluginManifest {
            plugin_id: "cairn-plugin-spanner".to_string(),
            binary_path: bin_path.clone(),
            expected_sha256: Some(sha),
            engine: EngineId::CloudSpanner,
            requires_external_network: false,
        };
        let snapshot = verify_and_snapshot_sidecar_binary(&manifest, true).unwrap();
        assert!(
            verify_binary_identity_unchanged(&bin_path, &manifest.plugin_id, &snapshot).is_ok()
        );

        // Tampering with the file changes its identity and MUST be rejected
        std::fs::write(&bin_path, b"tampered-sidecar-binary-with-extra-bytes").unwrap();
        let err = verify_binary_identity_unchanged(&bin_path, &manifest.plugin_id, &snapshot)
            .unwrap_err();
        assert!(matches!(err, CairnError::PolicyDenied(_)), "got: {err}");
    }
}
