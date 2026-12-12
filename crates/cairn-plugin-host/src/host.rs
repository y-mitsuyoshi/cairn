//! Out-of-process Sidecar host implementing `DataSourceDriver` and `RelationalDriver`.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow_ipc::reader::StreamReader;
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnSummary,
    DataSourceDriver, EngineId, ExecutionContext, HealthStatus, Paradigm, Redactor,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SqlDialect,
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use uuid::Uuid;

use crate::manifest::{verify_plugin_manifest, PluginManifest};
use crate::protocol::{
    decode_arrow_frame_payload, read_frame, write_frame, FrameType, JsonRpcRequest, JsonRpcResponse,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const RPC_TIMEOUT: Duration = Duration::from_secs(30);

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<CairnResult<serde_json::Value>>>>>;
type StreamMap = Arc<Mutex<HashMap<Uuid, mpsc::UnboundedSender<Vec<u8>>>>>;

#[derive(Debug, Deserialize)]
struct ExecuteRpcResult {
    is_result_set: bool,
    #[serde(default)]
    columns: Vec<ColumnSummary>,
    #[serde(default)]
    rows_affected: u64,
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
    next_id: AtomicU64,
    crashed: Arc<AtomicBool>,
    spill_dir: PathBuf,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    stderr_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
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
        verify_plugin_manifest(&manifest, air_gapped)?;

        let mut child = Command::new(&manifest.binary_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                CairnError::sidecar_crashed(format!(
                    "failed to spawn sidecar `{}`: {e}",
                    manifest.plugin_id
                ))
            })?;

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
        let crashed = Arc::new(AtomicBool::new(false));

        // Redacted stderr drain task (prevents deadlocks and credential leaks).
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _redacted = Redactor::redact(&line);
            }
        });

        let pending_loop = Arc::clone(&pending_rpc);
        let streams_loop = Arc::clone(&arrow_streams);
        let crashed_loop = Arc::clone(&crashed);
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
                                let map = streams_loop.lock().await;
                                if let Some(tx) = map.get(&req_id) {
                                    let _ = tx.send(arrow_bytes.to_vec());
                                }
                            }
                        }
                    },
                    Ok(None) | Err(_) => {
                        crashed_loop.store(true, Ordering::SeqCst);
                        let mut pending = pending_loop.lock().await;
                        for (_, tx) in pending.drain() {
                            let _ = tx.send(Err(CairnError::sidecar_crashed(format!(
                                "sidecar plugin `{plugin_label}` terminated unexpectedly"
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
            next_id: AtomicU64::new(1),
            crashed,
            spill_dir: spill_dir.unwrap_or_else(default_spill_dir),
            reader_task: Mutex::new(Some(reader_task)),
            stderr_task: Mutex::new(Some(stderr_task)),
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

    /// Force-kill the child process (used for testing crash isolation or emergency teardown).
    pub async fn terminate_child(&self) {
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> CairnResult<serde_json::Value> {
        if self.is_crashed() {
            return Err(CairnError::sidecar_crashed(format!(
                "sidecar plugin `{}` is no longer running",
                self.plugin_id
            )));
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
                return Err(CairnError::sidecar_crashed(format!(
                    "failed writing RPC `{method}` to sidecar `{}`: {err}",
                    self.plugin_id
                )));
            }
        }

        tokio::time::timeout(RPC_TIMEOUT, rx)
            .await
            .map_err(|_| CairnError::timeout(format!("sidecar RPC `{method}` timed out")))?
            .map_err(|_| {
                CairnError::sidecar_crashed(format!(
                    "sidecar plugin `{}` closed channel during `{method}`",
                    self.plugin_id
                ))
            })?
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
}

fn map_rpc_error(code: i64, msg: &str) -> CairnError {
    match code {
        -32001 => CairnError::read_only_violation(msg),
        -32002 => CairnError::Cancelled,
        -32003 => CairnError::auth_failed(msg),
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
        let val = self.rpc_call("driver.ping", serde_json::json!({})).await?;
        Ok(serde_json::from_value(val)?)
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let _ = self
            .rpc_call("driver.disconnect", serde_json::json!({}))
            .await;
        self.terminate_child().await;
        if let Some(t) = self.reader_task.lock().await.take() {
            t.abort();
        }
        if let Some(t) = self.stderr_task.lock().await.take() {
            t.abort();
        }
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
            .rpc_call("relational.introspect", serde_json::json!({}))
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
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        {
            let mut streams = self.arrow_streams.lock().await;
            streams.insert(request_id, tx);
        }

        let started = Instant::now();
        let rpc_res = self
            .rpc_call(
                "relational.execute",
                serde_json::json!({
                    "requestId": request_id.to_string(),
                    "sql": sql,
                    "readOnly": ctx.read_only,
                }),
            )
            .await;

        {
            let mut streams = self.arrow_streams.lock().await;
            streams.remove(&request_id);
        }

        let result_val = rpc_res?;
        let parsed: ExecuteRpcResult = serde_json::from_value(result_val)?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if !parsed.is_result_set {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: parsed.rows_affected,
                elapsed_ms,
            });
        }

        // Collect all 0x02 Arrow IPC chunks received for this request and spill directly into 0600 ArrowPageHandle.
        let mut writer_opt: Option<ArrowPageWriter> = None;
        while let Ok(chunk_bytes) = rx.try_recv() {
            if chunk_bytes.is_empty() {
                continue;
            }
            let reader = StreamReader::try_new(Cursor::new(chunk_bytes), None)?;
            let schema = reader.schema();
            let writer = match writer_opt.as_mut() {
                Some(w) => w,
                None => {
                    writer_opt = Some(ArrowPageWriter::create(&self.spill_dir, schema)?);
                    writer_opt
                        .as_mut()
                        .ok_or_else(|| CairnError::internal("arrow writer initialization failed"))?
                }
            };
            for batch_res in reader {
                let batch = batch_res?;
                writer.write_batch(&batch)?;
            }
        }

        let handle: ArrowPageHandle = match writer_opt {
            Some(w) => w.finish()?,
            None => {
                let empty_schema = Arc::new(arrow_schema::Schema::empty());
                ArrowPageWriter::create(&self.spill_dir, empty_schema)?.finish()?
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
}
