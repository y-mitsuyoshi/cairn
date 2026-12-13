//! Pure-Rust ClickHouse HTTP/HTTPS driver built on `cairn-core::http_client`.
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`) + optional `russh` SSH tunnel preserving real `opts.host` SNI.
//! - Credentials strictly in headers (`X-ClickHouse-User`, `X-ClickHouse-Key`), never in URL query.
//! - True server-side Read-Only mode via `readonly=1` query setting (plus runtime toggle).
//! - Deterministic `query_id=cairn_<uuid>` + out-of-band `KILL QUERY WHERE query_id='...' SYNC`.
//! - O(1)-RAM streaming `JSONCompactEachRowWithNamesAndTypes` -> 4,096-row `0600` Arrow IPC spill
//!   with lossless 64-bit integer string parsing.
//! - `system.{databases,tables,columns,processes,metrics}`, `SHOW CREATE TABLE`,
//!   `EXPLAIN json = 1, indexes = 1`, and `TableInfoSummary`.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BooleanBuilder, Float64Builder, Int32Builder, Int64Builder, StringBuilder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, now_epoch_ms, parse_clickhouse_explain_json, parse_text_explain_plan,
    percent_encode_query_component, split_statements, ArrowPageWriter, CairnError, CairnResult,
    ColumnMeta, ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, ExplainPlanResult,
    HealthStatus, HttpClient, HttpClientConfig, HttpRequest, HttpScheme, Paradigm, Redactor,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString,
    ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, StatementKind,
    TableInfoSummary, TableMeta, DEFAULT_HTTP_IO_TIMEOUT,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ssh::{SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT};
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_CH_STREAM_LINE_BYTES: usize = 16 * 1024 * 1024;
const CANCEL_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Connection parameters for ClickHouse HTTP/HTTPS interface (default port 8123 or 8443).
#[derive(Clone)]
pub struct ClickHouseConnectOptions {
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub username: String,
    pub password: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
}

impl fmt::Debug for ClickHouseConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

/// Safely quote a ClickHouse identifier inside backticks, escaping `\` before `` ` ``
/// and rejecting NUL bytes (`\0`).
pub fn quote_ch_ident(ident: &str) -> CairnResult<String> {
    if ident.contains('\0') {
        return Err(CairnError::invalid_input(
            "ClickHouse identifier cannot contain NUL bytes",
        ));
    }
    let escaped = ident.replace('\\', "\\\\").replace('`', "\\`");
    Ok(format!("`{escaped}`"))
}

fn is_readonly_setting_override_error(body: &str) -> bool {
    body.contains("Code: 164")
        && (body.contains("Cannot modify 'readonly'")
            || body.contains("setting 'readonly'")
            || body.contains("readonly setting"))
}

fn looks_like_ch_exception(line: &str) -> bool {
    line.contains("DB::Exception") || line.starts_with("Code: ")
}

async fn read_ch_line_bounded<R: tokio::io::AsyncBufRead + Unpin + ?Sized>(
    reader: &mut R,
    raw_buf: &mut Vec<u8>,
    io_timeout: Duration,
    cancel: &CancellationToken,
) -> CairnResult<Option<String>> {
    raw_buf.clear();
    let mut limited = reader.take((MAX_CH_STREAM_LINE_BYTES + 1) as u64);
    let read_res = tokio::select! {
        () = cancel.cancelled() => return Err(CairnError::Cancelled),
        r = tokio::time::timeout(io_timeout, limited.read_until(b'\n', raw_buf)) => match r {
            Ok(inner) => inner.map_err(|e| {
                CairnError::protocol(format!("ClickHouse stream read failed: {e}"))
            })?,
            Err(_) => {
                return Err(CairnError::timeout(format!(
                    "ClickHouse stream read timed out after {}s",
                    io_timeout.as_secs()
                )));
            }
        },
    };
    if read_res == 0 {
        return Ok(None);
    }
    if raw_buf.len() > MAX_CH_STREAM_LINE_BYTES {
        return Err(CairnError::protocol(format!(
            "ClickHouse streaming row line exceeded {} MiB safety limit",
            MAX_CH_STREAM_LINE_BYTES / (1024 * 1024)
        )));
    }
    Ok(Some(String::from_utf8_lossy(raw_buf).into_owned()))
}

fn escape_ch_str(val: &str) -> String {
    val.replace('\\', "\\\\").replace('\'', "\\'")
}

fn unwrap_ch_type(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if let Some(inner) = s
            .strip_prefix("Nullable(")
            .and_then(|r| r.strip_suffix(')'))
        {
            s = inner.trim();
            continue;
        }
        if let Some(inner) = s
            .strip_prefix("LowCardinality(")
            .and_then(|r| r.strip_suffix(')'))
        {
            s = inner.trim();
            continue;
        }
        break;
    }
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChArrowKind {
    Bool,
    Int32,
    Int64,
    UInt64,
    Float64,
    Utf8,
}

impl ChArrowKind {
    fn from_ch_type(raw: &str) -> Self {
        match unwrap_ch_type(raw) {
            "Bool" => Self::Bool,
            "Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" => Self::Int32,
            "Int64" | "UInt32" => Self::Int64,
            "UInt64" => Self::UInt64,
            "Float32" | "Float64" => Self::Float64,
            _ => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Bool => DataType::Boolean,
            Self::Int32 => DataType::Int32,
            Self::Int64 => DataType::Int64,
            Self::UInt64 => DataType::UInt64,
            Self::Float64 => DataType::Float64,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

fn build_ch_batch(
    schema: &Arc<Schema>,
    kinds: &[ChArrowKind],
    rows: &[Vec<serde_json::Value>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            ChArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(serde_json::Value::Number(num)) => {
                            b.append_value(num.as_i64().unwrap_or(0) != 0);
                        }
                        Some(serde_json::Value::String(s)) => {
                            b.append_value(s == "1" || s.eq_ignore_ascii_case("true"));
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected ClickHouse Bool cell at col {col_idx}: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            ChArrowKind::Int32 => {
                let mut b = Int32Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num
                                .as_i64()
                                .and_then(|x| i32::try_from(x).ok())
                                .ok_or_else(|| {
                                    CairnError::protocol(format!(
                                        "ClickHouse Int32 overflow at col {col_idx}: {num}"
                                    ))
                                })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<i32>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "ClickHouse Int32 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected ClickHouse Int32 cell at col {col_idx}: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            ChArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_i64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "ClickHouse Int64 out of range at col {col_idx}: {num}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "ClickHouse Int64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected ClickHouse Int64 cell at col {col_idx}: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            ChArrowKind::UInt64 => {
                let mut b = UInt64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_u64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "ClickHouse UInt64 out of range at col {col_idx}: {num}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<u64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "ClickHouse UInt64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected ClickHouse UInt64 cell at col {col_idx}: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            ChArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_f64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "ClickHouse Float64 invalid number at col {col_idx}: {num}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => match s.trim() {
                            "nan" | "NaN" => b.append_value(f64::NAN),
                            "inf" | "Infinity" => b.append_value(f64::INFINITY),
                            "-inf" | "-Infinity" => b.append_value(f64::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f64>().map_err(|e| {
                                    CairnError::protocol(format!(
                                        "ClickHouse Float64 parse failed `{other}`: {e}"
                                    ))
                                })?;
                                b.append_value(v);
                            }
                        },
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected ClickHouse Float64 cell at col {col_idx}: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            ChArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn map_ch_http_error(status: u16, body: &str) -> CairnError {
    let trimmed = body.trim();
    if status == 401 || status == 403 {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("readonly") || lower.contains("cannot execute query in readonly mode") {
            return CairnError::read_only_violation(trimmed);
        }
        return CairnError::auth_failed(format!("ClickHouse HTTP {status}: {trimmed}"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("readonly") || lower.contains("code: 164") {
        return CairnError::read_only_violation(trimmed);
    }
    if lower.contains("query was cancelled") || lower.contains("code: 394") {
        return CairnError::Cancelled;
    }
    CairnError::protocol(format!("ClickHouse HTTP {status}: {trimmed}"))
}

fn parse_ch_summary_written_rows(header_val: Option<&str>) -> u64 {
    let Some(raw) = header_val else {
        return 0;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return 0;
    };
    val.get("written_rows")
        .or_else(|| val.get("result_rows"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0)
}

fn json_cell_str(cell: Option<&serde_json::Value>) -> Option<String> {
    match cell? {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Pure-Rust ClickHouse HTTP/HTTPS driver.
pub struct ClickHouseDriver {
    client: HttpClient,
    username: String,
    password: Option<SecretString>,
    active_database: RwLock<Option<String>>,
    active_query_ids: Arc<Mutex<HashMap<Uuid, String>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl ClickHouseDriver {
    /// Connect to ClickHouse HTTP/HTTPS directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: ClickHouseConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let scheme = if opts.tls.enabled {
            HttpScheme::Https
        } else {
            HttpScheme::Http
        };
        let mut cfg = HttpClientConfig::new(scheme, opts.host.clone(), opts.port);
        cfg.tunnel_local_addr = tunnel.as_ref().map(SshTunnelHandle::local_addr);
        cfg.tls = opts.tls.clone();
        cfg.connect_timeout = opts
            .connect_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT);
        cfg.io_timeout = opts
            .io_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_HTTP_IO_TIMEOUT);

        let client = HttpClient::new(cfg)?;
        let driver = Self {
            client,
            username: opts.username,
            password: opts.password,
            active_database: RwLock::new(
                opts.database
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty()),
            ),
            active_query_ids: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        };

        // Verify connectivity & credentials via `SELECT version()`
        let cancel = CancellationToken::new();
        let _ = driver
            .query_text("SELECT version()", true, None, &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_database(&self) -> Option<String> {
        self.active_database.read().ok().and_then(|g| g.clone())
    }

    fn set_active_database(&self, db: Option<String>) {
        if let Ok(mut g) = self.active_database.write() {
            *g = db.filter(|s| !s.trim().is_empty());
        }
    }

    fn build_request(
        &self,
        sql: &str,
        enforce_ro: bool,
        query_id: Option<&str>,
        default_format: Option<&str>,
    ) -> HttpRequest {
        let mut qs_parts: Vec<String> = Vec::new();
        if enforce_ro {
            qs_parts.push("readonly=1".to_string());
        }
        if let Some(qid) = query_id {
            qs_parts.push(format!("query_id={}", percent_encode_query_component(qid)));
        }
        if let Some(fmt) = default_format {
            qs_parts.push(format!(
                "default_format={}",
                percent_encode_query_component(fmt)
            ));
        }
        let path = if qs_parts.is_empty() {
            "/".to_string()
        } else {
            format!("/?{}", qs_parts.join("&"))
        };

        let mut req = HttpRequest::post(path)
            .header("X-ClickHouse-User", self.username.clone())
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(sql.as_bytes().to_vec());

        if let Some(pw) = &self.password {
            req = req.header("X-ClickHouse-Key", pw.expose().to_string());
        }
        if let Some(db) = self.active_database() {
            req = req.header("X-ClickHouse-Database", db);
        }
        req
    }

    async fn query_text(
        &self,
        sql: &str,
        enforce_ro: bool,
        default_format: Option<&str>,
        cancel: &CancellationToken,
    ) -> CairnResult<String> {
        let req = self.build_request(sql, enforce_ro, None, default_format);
        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            if enforce_ro && is_readonly_setting_override_error(&text) {
                let stmts = split_statements(sql, SqlDialect::ClickHouse);
                if stmts.is_empty() || stmts.iter().all(|s| s.kind == StatementKind::Read) {
                    let retry_req = self.build_request(sql, false, None, default_format);
                    let retry_resp = self.client.send(&retry_req, cancel).await?;
                    let retry_text = retry_resp.body_string_lossy();
                    if retry_resp.is_success() {
                        return Ok(retry_text);
                    }
                    return Err(map_ch_http_error(retry_resp.status, &retry_text));
                }
            }
            return Err(map_ch_http_error(resp.status, &text));
        }
        Ok(text)
    }

    async fn query_compact_rows(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<Vec<serde_json::Value>>> {
        let text = self
            .query_text(sql, true, Some("JSONCompactEachRow"), cancel)
            .await?;
        let mut rows = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Vec<serde_json::Value> = serde_json::from_str(trimmed).map_err(|e| {
                CairnError::protocol(format!("invalid ClickHouse JSONCompactEachRow line: {e}"))
            })?;
            rows.push(parsed);
        }
        Ok(rows)
    }

    async fn kill_query_id_on_server(
        client: HttpClient,
        username: String,
        password: Option<SecretString>,
        query_id: String,
    ) {
        if !query_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return;
        }
        let kill_sql = format!("KILL QUERY WHERE query_id = '{query_id}' SYNC");
        let mut req = HttpRequest::post("/")
            .header("X-ClickHouse-User", username)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(kill_sql.into_bytes());
        if let Some(pw) = &password {
            req = req.header("X-ClickHouse-Key", pw.expose().to_string());
        }
        let cancel = CancellationToken::new();
        let _ = tokio::time::timeout(CANCEL_RPC_TIMEOUT, client.send(&req, &cancel)).await;
    }
}

#[async_trait]
impl DataSourceDriver for ClickHouseDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::ClickHouse
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let version = self
            .query_text("SELECT version()", true, Some("TabSeparated"), &ctx.cancel)
            .await?
            .trim()
            .to_string();
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("ClickHouse {version}")),
            detail: Some(if self.is_read_only() {
                "read-only (readonly=1)".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let qids: Vec<String> = self
            .active_query_ids
            .lock()
            .map(|mut g| g.drain().map(|(_, q)| q).collect())
            .unwrap_or_default();
        for qid in qids {
            Self::kill_query_id_on_server(
                self.client.clone(),
                self.username.clone(),
                self.password.clone(),
                qid,
            )
            .await;
        }
        let mut tunnel_guard = self.tunnel.lock().await;
        if let Some(tunnel) = tunnel_guard.take() {
            tunnel.close().await;
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for ClickHouseDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::ClickHouse
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let active_db = self.active_database();
        let db_where = match active_db.as_deref() {
            Some(db) => format!("database = '{}'", escape_ch_str(db)),
            None => {
                "database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')".to_string()
            }
        };

        let table_rows = self
            .query_compact_rows(
                &format!(
                    "SELECT database, name, engine \
                     FROM system.tables \
                     WHERE {db_where} \
                     ORDER BY database, name"
                ),
                &ctx.cancel,
            )
            .await?;

        let col_rows = self
            .query_compact_rows(
                &format!(
                    "SELECT database, table, name, type, default_expression, \
                            is_in_primary_key, is_in_sorting_key \
                     FROM system.columns \
                     WHERE {db_where} \
                     ORDER BY database, table, position"
                ),
                &ctx.cancel,
            )
            .await?;

        let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
        for r in col_rows {
            let (Some(db), Some(tbl), Some(cname)) = (
                json_cell_str(r.first()),
                json_cell_str(r.get(1)),
                json_cell_str(r.get(2)),
            ) else {
                continue;
            };
            let dtype = json_cell_str(r.get(3)).unwrap_or_else(|| "String".to_string());
            let nullable = dtype.starts_with("Nullable(");
            let default_expr = json_cell_str(r.get(4)).filter(|s| !s.is_empty());
            let is_pk = r
                .get(5)
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0)
                != 0;
            cols_by_table
                .entry((db, tbl))
                .or_default()
                .push(ColumnMeta {
                    name: cname,
                    data_type: dtype,
                    nullable,
                    is_primary_key: is_pk,
                    default_expr,
                });
        }

        let mut ns_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for r in table_rows {
            let (Some(db), Some(tbl)) = (json_cell_str(r.first()), json_cell_str(r.get(1))) else {
                continue;
            };
            let engine = json_cell_str(r.get(2)).unwrap_or_default();
            let lower_eng = engine.to_ascii_lowercase();
            let kind = if lower_eng.contains("materializedview") {
                "materialized_view".to_string()
            } else if lower_eng.contains("view") {
                "view".to_string()
            } else {
                "table".to_string()
            };
            let columns = cols_by_table
                .remove(&(db.clone(), tbl.clone()))
                .unwrap_or_default();
            ns_map.entry(db).or_default().push(TableMeta {
                name: tbl,
                kind,
                columns,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                parent_table: None,
            });
        }

        let mut namespaces: Vec<SchemaNamespace> = ns_map
            .into_iter()
            .map(|(name, tables)| SchemaNamespace { name, tables })
            .collect();
        namespaces.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(RelationalSchema { namespaces })
    }

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let effective_ro = self.is_read_only() || ctx.read_only;
        let stmts = split_statements(sql, SqlDialect::ClickHouse);
        let is_read = stmts.is_empty() || stmts.iter().all(|s| s.kind == StatementKind::Read);

        let query_id = format!("cairn_{}", ctx.request_id.simple());
        if let Ok(mut guard) = self.active_query_ids.lock() {
            guard.insert(ctx.request_id, query_id.clone());
        }

        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_watch = ctx.cancel.clone();
        let kill_client = self.client.clone();
        let kill_user = self.username.clone();
        let kill_pass = self.password.clone();
        let kill_qid = query_id.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_watch.cancelled() => {
                    Self::kill_query_id_on_server(
                        kill_client,
                        kill_user,
                        kill_pass,
                        kill_qid,
                    )
                    .await;
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let started = Instant::now();
        let io_timeout = self.client.config().io_timeout;
        let exec_res = async {
            let default_fmt = if is_read {
                Some("JSONCompactEachRowWithNamesAndTypes")
            } else {
                None
            };
            let req = self.build_request(sql, effective_ro, Some(&query_id), default_fmt);
            let mut streaming = self.client.send_streaming(&req, &ctx.cancel).await?;

            if !streaming.is_success() {
                let mut err_buf = Vec::new();
                let mut take = (&mut *streaming.body).take(MAX_ERROR_BODY_BYTES as u64);
                let _ = take.read_to_end(&mut err_buf).await;
                let err_text = String::from_utf8_lossy(&err_buf);
                if effective_ro && is_read && is_readonly_setting_override_error(&err_text) {
                    // Server user already enforces readonly=1 and forbids overriding the setting.
                    let retry_req = self.build_request(sql, false, Some(&query_id), default_fmt);
                    streaming = self.client.send_streaming(&retry_req, &ctx.cancel).await?;
                    if !streaming.is_success() {
                        let mut retry_err = Vec::new();
                        let mut take2 = (&mut *streaming.body).take(MAX_ERROR_BODY_BYTES as u64);
                        let _ = take2.read_to_end(&mut retry_err).await;
                        let retry_text = String::from_utf8_lossy(&retry_err);
                        return Err(map_ch_http_error(streaming.status, &retry_text));
                    }
                } else {
                    return Err(map_ch_http_error(streaming.status, &err_text));
                }
            }

            let summary_header = streaming.header("x-clickhouse-summary").map(str::to_string);

            if !is_read {
                // Drain small acknowledgement body cleanly
                let mut sink = Vec::new();
                let mut take = (&mut *streaming.body).take(MAX_ERROR_BODY_BYTES as u64);
                let _ = take.read_to_end(&mut sink).await;
                let rows_affected = parse_ch_summary_written_rows(summary_header.as_deref());
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                return Ok(RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                });
            }

            // Read line 1 (column names) and line 2 (column types) incrementally with timeout + cap
            let mut raw_line = Vec::with_capacity(1024);
            let Some(names_line) =
                read_ch_line_bounded(&mut *streaming.body, &mut raw_line, io_timeout, &ctx.cancel)
                    .await?
            else {
                let rows_affected = parse_ch_summary_written_rows(summary_header.as_deref());
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                return Ok(RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                });
            };
            if names_line.trim().is_empty() {
                let rows_affected = parse_ch_summary_written_rows(summary_header.as_deref());
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                return Ok(RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                });
            }
            if looks_like_ch_exception(names_line.trim()) {
                return Err(map_ch_http_error(500, names_line.trim()));
            }

            let Some(types_line) =
                read_ch_line_bounded(&mut *streaming.body, &mut raw_line, io_timeout, &ctx.cancel)
                    .await?
            else {
                return Err(CairnError::protocol(
                    "ClickHouse JSONCompactEachRowWithNamesAndTypes missing types header line",
                ));
            };
            if looks_like_ch_exception(types_line.trim()) {
                return Err(map_ch_http_error(500, types_line.trim()));
            }

            let col_names: Vec<String> = serde_json::from_str(names_line.trim()).map_err(|e| {
                CairnError::protocol(format!("invalid ClickHouse column names header: {e}"))
            })?;
            let col_types: Vec<String> = serde_json::from_str(types_line.trim()).map_err(|e| {
                CairnError::protocol(format!("invalid ClickHouse column types header: {e}"))
            })?;
            if col_names.len() != col_types.len() {
                return Err(CairnError::protocol(format!(
                    "ClickHouse header mismatch: {} column names vs {} column types",
                    col_names.len(),
                    col_types.len()
                )));
            }

            let kinds: Vec<ChArrowKind> = col_types
                .iter()
                .map(|t| ChArrowKind::from_ch_type(t))
                .collect();
            let fields: Vec<Field> = col_names
                .iter()
                .zip(kinds.iter())
                .map(|(name, kind)| Field::new(name, kind.arrow_type(), true))
                .collect();
            let summaries: Vec<ColumnSummary> = col_names
                .iter()
                .zip(col_types.iter())
                .map(|(name, dtype)| ColumnSummary {
                    name: name.clone(),
                    data_type: dtype.clone(),
                    nullable: dtype.starts_with("Nullable("),
                })
                .collect();

            let schema = Arc::new(Schema::new(fields));
            let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
            let mut chunk: Vec<Vec<serde_json::Value>> =
                Vec::with_capacity(STREAM_BATCH_ROWS.min(256));

            while let Some(line_buf) =
                read_ch_line_bounded(&mut *streaming.body, &mut raw_line, io_timeout, &ctx.cancel)
                    .await?
            {
                let trimmed = line_buf.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let row: Vec<serde_json::Value> = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        if looks_like_ch_exception(trimmed) {
                            return Err(map_ch_http_error(500, trimmed));
                        }
                        return Err(CairnError::protocol(format!(
                            "invalid ClickHouse row JSON: {e}"
                        )));
                    }
                };
                chunk.push(row);
                if chunk.len() >= STREAM_BATCH_ROWS {
                    let batch = build_ch_batch(&schema, &kinds, &chunk)?;
                    writer.write_batch(&batch)?;
                    chunk.clear();
                }
            }

            if !chunk.is_empty() {
                let batch = build_ch_batch(&schema, &kinds, &chunk)?;
                writer.write_batch(&batch)?;
            }

            let handle = writer.finish()?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(RelationalExecutionOutcome::ResultSet {
                handle,
                columns: summaries,
                elapsed_ms,
            })
        }
        .await;

        watcher_done.cancel();
        let _ = watcher.await;
        if let Ok(mut guard) = self.active_query_ids.lock() {
            guard.remove(&ctx.request_id);
        }
        exec_res
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let qid = self
            .active_query_ids
            .lock()
            .ok()
            .and_then(|g| g.get(&request_id).cloned());
        if let Some(q) = qid {
            Self::kill_query_id_on_server(
                self.client.clone(),
                self.username.clone(),
                self.password.clone(),
                q,
            )
            .await;
        }
        Ok(())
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
        let db = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_database());
        let target = match db.as_deref() {
            Some(d) => format!("{}.{}", quote_ch_ident(d)?, quote_ch_ident(table)?),
            None => quote_ch_ident(table)?,
        };
        let rows = self
            .query_compact_rows(&format!("SHOW CREATE TABLE {target}"), &ctx.cancel)
            .await?;
        rows.first()
            .and_then(|r| json_cell_str(r.first()))
            .ok_or_else(|| CairnError::not_found(format!("ClickHouse table `{table}` not found")))
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let rows = self
            .query_compact_rows(
                "SELECT name FROM system.databases ORDER BY name",
                &ctx.cancel,
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| json_cell_str(r.first()))
            .collect())
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "ClickHouse database name cannot be empty",
            ));
        }
        let cancel = CancellationToken::new();
        let rows = self
            .query_compact_rows(
                &format!(
                    "SELECT name FROM system.databases WHERE name = '{}' LIMIT 1",
                    escape_ch_str(trimmed)
                ),
                &cancel,
            )
            .await?;
        if rows.is_empty() {
            return Err(CairnError::not_found(format!(
                "ClickHouse database `{trimmed}` not found"
            )));
        }
        self.set_active_database(Some(trimmed.to_string()));
        Ok(())
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let rows = self
            .query_compact_rows(
                "SELECT query_id, user, toString(address), current_database, \
                        query_kind, toUInt64(elapsed * 1000), query \
                 FROM system.processes \
                 ORDER BY elapsed DESC \
                 LIMIT 200",
                &ctx.cancel,
            )
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id = json_cell_str(r.first()).unwrap_or_default();
            let user = json_cell_str(r.get(1)).filter(|s| !s.is_empty());
            let host = json_cell_str(r.get(2)).filter(|s| !s.is_empty());
            let database = json_cell_str(r.get(3)).filter(|s| !s.is_empty());
            let command = json_cell_str(r.get(4)).filter(|s| !s.is_empty());
            let duration_ms = json_cell_str(r.get(5)).and_then(|s| s.parse::<u64>().ok());
            let info = json_cell_str(r.get(6))
                .filter(|s| !s.is_empty())
                .map(|q| Redactor::redact(&q));
            out.push(ServerProcessEntry {
                id,
                user,
                host,
                database,
                command,
                state: Some("running".to_string()),
                duration_ms,
                info,
            });
        }
        Ok(out)
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "ClickHouse KILL QUERY is blocked in read-only mode",
            ));
        }
        let qid = process_id.trim();
        if qid.is_empty()
            || qid.len() > 128
            || !qid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(CairnError::invalid_input(format!(
                "invalid ClickHouse query_id `{process_id}`"
            )));
        }
        let _ = self
            .query_text(
                &format!("KILL QUERY WHERE query_id = '{qid}' SYNC"),
                false,
                None,
                &ctx.cancel,
            )
            .await?;
        Ok(true)
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let rows = self
            .query_compact_rows(
                "SELECT metric, toString(value), description \
                 FROM system.metrics \
                 WHERE metric IN ('Query', 'Merge', 'TCPConnection', 'HTTPConnection', 'MemoryTracking') \
                 ORDER BY metric",
                &ctx.cancel,
            )
            .await?;
        let mut metrics = Vec::with_capacity(rows.len());
        for r in rows {
            let Some(name) = json_cell_str(r.first()) else {
                continue;
            };
            let val = json_cell_str(r.get(1)).unwrap_or_else(|| "0".to_string());
            let unit = if name == "MemoryTracking" {
                Some("bytes".to_string())
            } else {
                None
            };
            metrics.push(ServerMetricItem {
                key: name.to_ascii_lowercase(),
                label: name,
                value: val,
                unit,
                category: "server".to_string(),
            });
        }
        Ok(ServerMetricsSnapshot {
            engine: EngineId::ClickHouse,
            summary: format!("ClickHouse ({} live metrics)", metrics.len()),
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        _analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let cleaned = crate::strip_leading_explain_prefix(sql);
        let raw = self
            .query_text(
                &format!("EXPLAIN json = 1, indexes = 1 {cleaned}"),
                true,
                Some("TabSeparatedRaw"),
                &ctx.cancel,
            )
            .await?;
        let trimmed = raw.trim();
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            parse_clickhouse_explain_json(trimmed, false)
        } else {
            Ok(parse_text_explain_plan(
                trimmed,
                EngineId::ClickHouse,
                SqlDialect::ClickHouse,
                false,
            ))
        }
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
        let db = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_database())
            .unwrap_or_else(|| "default".to_string());

        let meta_rows = self
            .query_compact_rows(
                &format!(
                    "SELECT engine, total_rows, total_bytes, comment \
                     FROM system.tables \
                     WHERE database = '{}' AND name = '{}' \
                     LIMIT 1",
                    escape_ch_str(&db),
                    escape_ch_str(table)
                ),
                &ctx.cancel,
            )
            .await?;
        let Some(row) = meta_rows.first() else {
            return Err(CairnError::not_found(format!(
                "ClickHouse table `{db}.{table}` not found"
            )));
        };

        let engine_name = json_cell_str(row.first()).filter(|s| !s.is_empty());
        let sys_rows = json_cell_str(row.get(1)).and_then(|s| s.parse::<u64>().ok());
        let total_bytes = json_cell_str(row.get(2)).and_then(|s| s.parse::<u64>().ok());
        let comment = json_cell_str(row.get(3)).filter(|s| !s.is_empty());

        let count_sql = format!(
            "SELECT count() FROM {}.{}",
            quote_ch_ident(&db)?,
            quote_ch_ident(table)?
        );
        let exact_row_count = self
            .query_compact_rows(&count_sql, &ctx.cancel)
            .await
            .ok()
            .and_then(|r| r.first().and_then(|first| json_cell_str(first.first())))
            .and_then(|s| s.parse::<u64>().ok())
            .or(sys_rows);

        let ddl = self.get_table_ddl(ctx, Some(&db), table).await.ok();
        let table_type = if engine_name
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("view"))
        {
            "view".to_string()
        } else {
            "table".to_string()
        };

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: Some(db),
            table_type,
            exact_row_count,
            data_size_bytes: total_bytes,
            index_size_bytes: None,
            total_size_bytes: total_bytes,
            engine_name,
            collation: None,
            comment,
            parent_table: None,
            ddl,
        })
    }
}
