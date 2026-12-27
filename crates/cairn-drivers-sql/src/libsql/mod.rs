//! Pure-Rust LibSQL / Turso driver speaking Hrana v2 over HTTP (`POST /v2/pipeline`).
//!
//! Features:
//! - Automatic `libsql://` -> `https://` URL mapping via `cairn-core::http_client` (`rustls` + `ring`).
//! - Refuses transmitting Bearer `auth_token` over plaintext `http://` to non-loopback hosts.
//! - Lossless Hrana v2 typed cell decoding (`integer` string i64, `float`, `text`, `blob` base64,
//!   `null`) with automatic mixed-affinity widening to `Utf8` and `0600` Arrow IPC spilling.
//! - Single-pipeline batched `sqlite_master` + `PRAGMA table_info/index_list/foreign_key_list`
//!   schema introspection (minimizing edge round-trips!).
//! - `EXPLAIN QUERY PLAN` via `parse_sqlite_explain_rows`, Read-Only enforcement, and `TableInfoSummary`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arrow_array::builder::{BinaryBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
};
use base64::Engine as _;
use cairn_core::{
    default_spill_dir, lex_sql, now_epoch_ms, parse_sqlite_explain_rows, split_statements,
    ArrowPageWriter, CairnError, CairnResult, ColumnMeta, ColumnSummary, DataSourceDriver,
    EngineId, ExecutionContext, ExplainPlanResult, ForeignKeyMeta, HealthStatus, HttpClient,
    HttpClientConfig, HttpRequest, HttpScheme, IndexMeta, Paradigm, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString, ServerMetricItem,
    ServerMetricsSnapshot, SqlDialect, SqlStatement, SqlTokenKind, StatementKind, TableInfoSummary,
    TableMeta, DEFAULT_HTTP_IO_TIMEOUT,
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;

/// Connection parameters for LibSQL / Turso (`libsql://`, `https://`, or local `sqld` `http://`).
#[derive(Clone)]
pub struct LibsqlConnectOptions {
    pub url: String,
    pub auth_token: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
}

impl fmt::Debug for LibsqlConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibsqlConnectOptions")
            .field("url", &self.url)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

fn quote_sqlite_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn escape_sql_str(val: &str) -> String {
    val.replace('\'', "''")
}

#[derive(Debug, Clone)]
enum HranaCell {
    Null,
    Integer(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl HranaCell {
    fn from_json(val: &serde_json::Value) -> CairnResult<Self> {
        let ty = val
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("null");
        match ty {
            "null" => Ok(Self::Null),
            "integer" => {
                let raw = val
                    .get("value")
                    .ok_or_else(|| CairnError::protocol("Hrana integer cell missing `value`"))?;
                let v = raw
                    .as_i64()
                    .or_else(|| raw.as_str().and_then(|s| s.parse::<i64>().ok()))
                    .ok_or_else(|| {
                        CairnError::protocol(format!("invalid Hrana integer cell: {raw}"))
                    })?;
                Ok(Self::Integer(v))
            }
            "float" => {
                let raw = val
                    .get("value")
                    .ok_or_else(|| CairnError::protocol("Hrana float cell missing `value`"))?;
                let v = raw
                    .as_f64()
                    .or_else(|| raw.as_str().and_then(|s| s.parse::<f64>().ok()))
                    .ok_or_else(|| {
                        CairnError::protocol(format!("invalid Hrana float cell: {raw}"))
                    })?;
                Ok(Self::Float(v))
            }
            "text" => {
                let s = val
                    .get("value")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(Self::Text(s))
            }
            "blob" => {
                let b64 = val
                    .get("base64")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let bytes = BASE64_STANDARD
                    .decode(b64)
                    .or_else(|_| BASE64_STANDARD_NO_PAD.decode(b64))
                    .map_err(|e| CairnError::protocol(format!("invalid Hrana blob base64: {e}")))?;
                Ok(Self::Blob(bytes))
            }
            other => Err(CairnError::protocol(format!(
                "unsupported Hrana cell type `{other}`"
            ))),
        }
    }

    fn as_string_lossless(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Integer(v) => Some(v.to_string()),
            Self::Float(v) => Some(v.to_string()),
            Self::Text(s) => Some(s.clone()),
            Self::Blob(bytes) => {
                use std::fmt::Write as _;
                let mut hex = String::with_capacity(2 + bytes.len() * 2);
                hex.push_str("0x");
                for &b in bytes {
                    let _ = write!(&mut hex, "{b:02x}");
                }
                Some(hex)
            }
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(v) => Some(*v),
            Self::Text(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct HranaStmtResult {
    cols: Vec<(String, Option<String>)>,
    rows: Vec<Vec<HranaCell>>,
    affected_row_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HranaArrowKind {
    Int64,
    Float64,
    Binary,
    Utf8,
}

impl HranaArrowKind {
    fn from_decltype(decl: Option<&str>) -> Option<Self> {
        let upper = decl?.trim().to_ascii_uppercase();
        if upper.contains("INT") {
            Some(Self::Int64)
        } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
            Some(Self::Float64)
        } else if upper.contains("BLOB") || upper.contains("BIN") {
            Some(Self::Binary)
        } else if upper.contains("CHAR") || upper.contains("TEXT") || upper.contains("CLOB") {
            Some(Self::Utf8)
        } else {
            None
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

fn infer_hrana_column_kinds(
    cols: &[(String, Option<String>)],
    rows: &[Vec<HranaCell>],
) -> Vec<HranaArrowKind> {
    let mut kinds: Vec<Option<HranaArrowKind>> = cols
        .iter()
        .map(|(_, decl)| HranaArrowKind::from_decltype(decl.as_deref()))
        .collect();

    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            let Some(slot) = kinds.get_mut(idx) else {
                continue;
            };
            let cell_kind = match cell {
                HranaCell::Null => continue,
                HranaCell::Integer(_) => HranaArrowKind::Int64,
                HranaCell::Float(_) => HranaArrowKind::Float64,
                HranaCell::Blob(_) => HranaArrowKind::Binary,
                HranaCell::Text(_) => HranaArrowKind::Utf8,
            };
            match *slot {
                None => *slot = Some(cell_kind),
                Some(prev) if prev == cell_kind => {}
                // Promote any mixed affinity (including Int64 + Float64) to Utf8 so 64-bit
                // integers > 2^53 are never silently corrupted via lossy f64 cast.
                _ => *slot = Some(HranaArrowKind::Utf8),
            }
        }
    }

    kinds
        .into_iter()
        .map(|k| k.unwrap_or(HranaArrowKind::Utf8))
        .collect()
}

fn build_hrana_batch(
    schema: &Arc<Schema>,
    kinds: &[HranaArrowKind],
    rows: &[Vec<HranaCell>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            HranaArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(HranaCell::Integer(v)) => b.append_value(*v),
                        Some(HranaCell::Null) | None => b.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Hrana Int64 cell at col {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            HranaArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(HranaCell::Float(v)) => b.append_value(*v),
                        Some(HranaCell::Integer(v)) => b.append_value(*v as f64),
                        Some(HranaCell::Null) | None => b.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Hrana Float64 cell at col {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            HranaArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(HranaCell::Blob(bytes)) => b.append_value(bytes),
                        Some(HranaCell::Null) | None => b.append_null(),
                        Some(other) => {
                            if let Some(s) = other.as_string_lossless() {
                                b.append_value(s.as_bytes());
                            } else {
                                b.append_null();
                            }
                        }
                    }
                }
                Arc::new(b.finish())
            }
            HranaArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx).and_then(HranaCell::as_string_lossless) {
                        Some(s) => b.append_value(s),
                        None => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

struct HranaStreamState {
    baton: Option<String>,
    redirect: Option<(HttpClient, String)>,
    in_transaction: bool,
}

fn compute_next_sqlite_tx_state(currently_in_tx: bool, stmts: &[SqlStatement]) -> bool {
    let mut in_tx = currently_in_tx;
    for stmt in stmts {
        let tokens = lex_sql(&stmt.raw_slice, SqlDialect::Sqlite);
        let words: Vec<String> = tokens
            .iter()
            .filter(|t| t.kind == SqlTokenKind::Word)
            .take(4)
            .map(|t| stmt.raw_slice[t.start..t.end].to_ascii_uppercase())
            .collect();
        let Some(first) = words.first().map(String::as_str) else {
            continue;
        };
        match first {
            "BEGIN" => in_tx = true,
            "COMMIT" | "END" => in_tx = false,
            "ROLLBACK" => {
                let is_savepoint = words.get(1).map(String::as_str) == Some("TO")
                    || (words.get(1).map(String::as_str) == Some("TRANSACTION")
                        && words.get(2).map(String::as_str) == Some("TO"));
                if !is_savepoint {
                    in_tx = false;
                }
            }
            _ => {}
        }
    }
    in_tx
}

/// Pure-Rust LibSQL / Turso Hrana v2 HTTP driver.
pub struct LibsqlDriver {
    client: HttpClient,
    base_path: String,
    tls: TlsConfig,
    connect_timeout: Duration,
    io_timeout: Duration,
    auth_token: Option<SecretString>,
    stream_state: AsyncMutex<HranaStreamState>,
    active_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl LibsqlDriver {
    /// Connect to a LibSQL / Turso Hrana v2 HTTP/HTTPS endpoint.
    pub async fn connect(opts: LibsqlConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let (mut cfg, base_path) = HttpClientConfig::from_url(&opts.url)?;
        let has_token = opts
            .auth_token
            .as_ref()
            .is_some_and(|t| !t.expose().trim().is_empty());
        if has_token && matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "LibSQL auth_token cannot be transmitted over plaintext HTTP to non-loopback hosts",
            ));
        }

        let connect_timeout = opts
            .connect_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT);
        let io_timeout = opts
            .io_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_HTTP_IO_TIMEOUT);

        cfg.tls = TlsConfig {
            enabled: matches!(cfg.scheme, HttpScheme::Https),
            ..opts.tls.clone()
        };
        cfg.connect_timeout = connect_timeout;
        cfg.io_timeout = io_timeout;

        let client = HttpClient::new(cfg)?;
        let driver = Self {
            client,
            base_path,
            tls: opts.tls,
            connect_timeout,
            io_timeout,
            auth_token: opts.auth_token,
            stream_state: AsyncMutex::new(HranaStreamState {
                baton: None,
                redirect: None,
                in_transaction: false,
            }),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        };

        let cancel = CancellationToken::new();
        let _ = driver
            .execute_stateless_pipeline(&["SELECT sqlite_version()"], &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    fn build_redirect_client(&self, base_url: &str) -> CairnResult<(HttpClient, String)> {
        let (mut cfg, redir_base_path) = HttpClientConfig::from_url(base_url)?;
        let has_token = self
            .auth_token
            .as_ref()
            .is_some_and(|t| !t.expose().trim().is_empty());
        if has_token && matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "LibSQL Hrana base_url redirect cannot downgrade auth_token to plaintext HTTP",
            ));
        }
        cfg.tls = TlsConfig {
            enabled: matches!(cfg.scheme, HttpScheme::Https),
            ..self.tls.clone()
        };
        cfg.connect_timeout = self.connect_timeout;
        cfg.io_timeout = self.io_timeout;
        Ok((HttpClient::new(cfg)?, redir_base_path))
    }

    fn parse_hrana_results(
        parsed: &serde_json::Value,
        expected_len: usize,
    ) -> CairnResult<Vec<HranaStmtResult>> {
        let results_arr = parsed
            .get("results")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| CairnError::protocol("Hrana v2 pipeline response missing `results`"))?;
        if results_arr.len() < expected_len {
            return Err(CairnError::protocol(format!(
                "Hrana v2 pipeline returned {} results for {} statements",
                results_arr.len(),
                expected_len
            )));
        }

        let mut out = Vec::with_capacity(expected_len);
        for entry in results_arr.iter().take(expected_len) {
            let entry_type = entry
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if entry_type == "error" {
                let msg = entry
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("LibSQL execution error");
                if msg.to_ascii_lowercase().contains("readonly") {
                    return Err(CairnError::read_only_violation(msg));
                }
                return Err(CairnError::protocol(msg));
            }
            let result = entry
                .get("response")
                .and_then(|r| r.get("result"))
                .ok_or_else(|| CairnError::protocol("Hrana execute response missing `result`"))?;

            let cols: Vec<(String, Option<String>)> = result
                .get("cols")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let name = c
                                .get("name")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("col_{i}"));
                            let decl = c
                                .get("decltype")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_string);
                            (name, decl)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut rows = Vec::new();
            if let Some(raw_rows) = result.get("rows").and_then(serde_json::Value::as_array) {
                rows.reserve(raw_rows.len());
                for raw_row in raw_rows {
                    let cells_arr = raw_row.as_array().ok_or_else(|| {
                        CairnError::protocol("Hrana row entry is not a JSON array")
                    })?;
                    let mut row = Vec::with_capacity(cells_arr.len());
                    for cell in cells_arr {
                        row.push(HranaCell::from_json(cell)?);
                    }
                    rows.push(row);
                }
            }

            let affected_row_count = result
                .get("affected_row_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);

            out.push(HranaStmtResult {
                cols,
                rows,
                affected_row_count,
            });
        }
        Ok(out)
    }

    async fn close_baton_best_effort(&self, baton: String, redirect: Option<(HttpClient, String)>) {
        let (client, base_path) = match redirect {
            Some((c, bp)) => (c, bp),
            None => (self.client.clone(), self.base_path.clone()),
        };
        let path = format!("{base_path}/v2/pipeline");
        let mut req = HttpRequest::post(path).json_body(
            serde_json::json!({
                "baton": baton,
                "requests": [{ "type": "close" }]
            })
            .to_string(),
        );
        if let Some(tok) = self
            .auth_token
            .as_ref()
            .map(SecretString::expose)
            .filter(|t| !t.trim().is_empty())
        {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let cancel = CancellationToken::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), client.send(&req, &cancel)).await;
    }

    /// Execute a one-shot metadata/probe pipeline without disturbing an active user transaction stream.
    async fn execute_stateless_pipeline(
        &self,
        sqls: &[&str],
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<HranaStmtResult>> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let mut requests: Vec<serde_json::Value> = sqls
            .iter()
            .map(|sql| {
                serde_json::json!({
                    "type": "execute",
                    "stmt": { "sql": sql }
                })
            })
            .collect();
        requests.push(serde_json::json!({ "type": "close" }));

        let path = format!("{}/v2/pipeline", self.base_path);
        let mut req = HttpRequest::post(path)
            .header("Accept", "application/json")
            .json_body(serde_json::json!({ "requests": requests }).to_string());

        if let Some(tok) = self
            .auth_token
            .as_ref()
            .map(SecretString::expose)
            .filter(|t| !t.trim().is_empty())
        {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }

        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            return match resp.status {
                401 | 403 => Err(CairnError::auth_failed(format!(
                    "LibSQL HTTP {}: {}",
                    resp.status,
                    text.trim()
                ))),
                _ => Err(CairnError::protocol(format!(
                    "LibSQL HTTP {}: {}",
                    resp.status,
                    text.trim()
                ))),
            };
        }

        let parsed: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| CairnError::protocol(format!("invalid Hrana v2 pipeline JSON: {e}")))?;
        Self::parse_hrana_results(&parsed, sqls.len())
    }

    /// Execute user SQL statements while maintaining a persistent Hrana stream/baton + `base_url`
    /// redirect whenever a transaction (`BEGIN`..`COMMIT`/`ROLLBACK`) is active.
    async fn execute_user_pipeline(
        &self,
        stmts: &[SqlStatement],
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<HranaStmtResult>> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let mut state = self.stream_state.lock().await;
        let next_in_tx = compute_next_sqlite_tx_state(state.in_transaction, stmts);
        let close_stream = !next_in_tx;

        let mut requests: Vec<serde_json::Value> = stmts
            .iter()
            .map(|stmt| {
                serde_json::json!({
                    "type": "execute",
                    "stmt": { "sql": stmt.raw_slice }
                })
            })
            .collect();
        if close_stream {
            requests.push(serde_json::json!({ "type": "close" }));
        }

        let mut payload = serde_json::Map::new();
        if let Some(ref b) = state.baton {
            payload.insert("baton".to_string(), serde_json::Value::String(b.clone()));
        }
        payload.insert("requests".to_string(), serde_json::Value::Array(requests));

        let (active_client, active_base_path) = match &state.redirect {
            Some((c, bp)) => (c, bp.as_str()),
            None => (&self.client, self.base_path.as_str()),
        };

        let path = format!("{active_base_path}/v2/pipeline");
        let mut req = HttpRequest::post(path)
            .header("Accept", "application/json")
            .json_body(serde_json::Value::Object(payload).to_string());

        if let Some(tok) = self
            .auth_token
            .as_ref()
            .map(SecretString::expose)
            .filter(|t| !t.trim().is_empty())
        {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }

        let resp = match active_client.send(&req, cancel).await {
            Ok(r) => r,
            Err(e) => {
                state.baton = None;
                state.redirect = None;
                state.in_transaction = false;
                return Err(e);
            }
        };
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            state.baton = None;
            state.redirect = None;
            state.in_transaction = false;
            return match resp.status {
                401 | 403 => Err(CairnError::auth_failed(format!(
                    "LibSQL HTTP {}: {}",
                    resp.status,
                    text.trim()
                ))),
                _ => Err(CairnError::protocol(format!(
                    "LibSQL HTTP {}: {}",
                    resp.status,
                    text.trim()
                ))),
            };
        }

        let parsed: serde_json::Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                state.baton = None;
                state.redirect = None;
                state.in_transaction = false;
                return Err(CairnError::protocol(format!(
                    "invalid Hrana v2 pipeline JSON: {e}"
                )));
            }
        };

        if close_stream {
            state.baton = None;
            state.redirect = None;
            state.in_transaction = false;
        } else {
            let next_baton = parsed
                .get("baton")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(base_url) = parsed
                .get("base_url")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                if next_baton.is_some() {
                    match self.build_redirect_client(base_url) {
                        Ok(redir) => state.redirect = Some(redir),
                        Err(e) => {
                            state.baton = None;
                            state.redirect = None;
                            state.in_transaction = false;
                            return Err(e);
                        }
                    }
                } else {
                    state.redirect = None;
                }
            } else if next_baton.is_none() {
                state.redirect = None;
            }
            state.in_transaction = next_baton.is_some();
            state.baton = next_baton;
        }

        match Self::parse_hrana_results(&parsed, stmts.len()) {
            Ok(out) => Ok(out),
            Err(err) => {
                let stale_baton = state.baton.take();
                let stale_redirect = state.redirect.take();
                state.in_transaction = false;
                drop(state);
                if let Some(b) = stale_baton {
                    self.close_baton_best_effort(b, stale_redirect).await;
                }
                Err(err)
            }
        }
    }
}

#[async_trait]
impl DataSourceDriver for LibsqlDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Libsql
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let results = self
            .execute_stateless_pipeline(&["SELECT sqlite_version()"], &ctx.cancel)
            .await?;
        let ver = results
            .first()
            .and_then(|r| r.rows.first())
            .and_then(|row| row.first())
            .and_then(HranaCell::as_string_lossless)
            .unwrap_or_else(|| "unknown".to_string());

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("LibSQL / SQLite {ver}")),
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let (baton, redirect) = {
            let mut st = self.stream_state.lock().await;
            st.in_transaction = false;
            (st.baton.take(), st.redirect.take())
        };
        if let Some(b) = baton {
            self.close_baton_best_effort(b, redirect).await;
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for LibsqlDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let master_res = self
            .execute_stateless_pipeline(
                &["SELECT name, type FROM sqlite_master \
                   WHERE type IN ('table', 'view') \
                     AND name NOT LIKE 'sqlite_%' \
                     AND name NOT LIKE '_litestream_%' \
                     AND name NOT LIKE 'libsql_%' \
                   ORDER BY name"],
                &ctx.cancel,
            )
            .await?;

        let table_entries: Vec<(String, String)> = master_res
            .first()
            .map(|r| {
                r.rows
                    .iter()
                    .filter_map(|row| {
                        Some((
                            row.first()?.as_string_lossless()?,
                            row.get(1)?.as_string_lossless()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if table_entries.is_empty() {
            return Ok(RelationalSchema {
                namespaces: vec![SchemaNamespace {
                    name: "main".to_string(),
                    tables: Vec::new(),
                }],
            });
        }

        // Batch ALL table_info, index_list, and foreign_key_list PRAGMAs in ONE HTTP round-trip!
        let mut pragma_sqls: Vec<String> = Vec::with_capacity(table_entries.len() * 3);
        for (tname, _) in &table_entries {
            let quoted = quote_sqlite_ident(tname);
            pragma_sqls.push(format!("PRAGMA table_info({quoted})"));
            pragma_sqls.push(format!("PRAGMA index_list({quoted})"));
            pragma_sqls.push(format!("PRAGMA foreign_key_list({quoted})"));
        }
        let pragma_refs: Vec<&str> = pragma_sqls.iter().map(String::as_str).collect();
        let pragma_results = self
            .execute_stateless_pipeline(&pragma_refs, &ctx.cancel)
            .await?;

        // Collect all secondary index names so we can batch PRAGMA index_info in 1 extra round-trip
        let mut idx_queries: Vec<(usize, String, bool)> = Vec::new();
        let mut idx_info_sqls: Vec<String> = Vec::new();

        for (t_idx, _) in table_entries.iter().enumerate() {
            if let Some(idx_list_res) = pragma_results.get(t_idx * 3 + 1) {
                for row in &idx_list_res.rows {
                    let Some(iname) = row.get(1).and_then(HranaCell::as_string_lossless) else {
                        continue;
                    };
                    let unique = row.get(2).and_then(HranaCell::as_i64).unwrap_or(0) != 0;
                    idx_info_sqls
                        .push(format!("PRAGMA index_info({})", quote_sqlite_ident(&iname)));
                    idx_queries.push((t_idx, iname, unique));
                }
            }
        }

        let mut indexes_by_tidx: HashMap<usize, Vec<IndexMeta>> = HashMap::new();
        if !idx_info_sqls.is_empty() {
            let refs: Vec<&str> = idx_info_sqls.iter().map(String::as_str).collect();
            if let Ok(info_results) = self.execute_stateless_pipeline(&refs, &ctx.cancel).await {
                for ((t_idx, iname, unique), res) in idx_queries.into_iter().zip(info_results) {
                    let cols: Vec<String> = res
                        .rows
                        .iter()
                        .filter_map(|row| row.get(2).and_then(HranaCell::as_string_lossless))
                        .collect();
                    indexes_by_tidx.entry(t_idx).or_default().push(IndexMeta {
                        name: iname,
                        columns: cols,
                        unique,
                    });
                }
            }
        }

        let mut tables = Vec::with_capacity(table_entries.len());
        for (t_idx, (tname, tkind)) in table_entries.into_iter().enumerate() {
            let columns: Vec<ColumnMeta> = pragma_results
                .get(t_idx * 3)
                .map(|res| {
                    res.rows
                        .iter()
                        .filter_map(|row| {
                            let name = row.get(1)?.as_string_lossless()?;
                            let dtype = row
                                .get(2)
                                .and_then(HranaCell::as_string_lossless)
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "ANY".to_string());
                            let not_null = row.get(3).and_then(HranaCell::as_i64).unwrap_or(0);
                            let default_expr = row.get(4).and_then(HranaCell::as_string_lossless);
                            let pk = row.get(5).and_then(HranaCell::as_i64).unwrap_or(0);
                            Some(ColumnMeta {
                                name,
                                data_type: dtype,
                                nullable: not_null == 0,
                                is_primary_key: pk > 0,
                                default_expr,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut fk_grouped: BTreeMap<i64, (String, Vec<(i64, String, Option<String>)>)> =
                BTreeMap::new();
            if let Some(fk_res) = pragma_results.get(t_idx * 3 + 2) {
                for row in &fk_res.rows {
                    let fk_id = row.first().and_then(HranaCell::as_i64).unwrap_or(0);
                    let seq = row.get(1).and_then(HranaCell::as_i64).unwrap_or(0);
                    let Some(ref_tbl) = row.get(2).and_then(HranaCell::as_string_lossless) else {
                        continue;
                    };
                    let Some(from_col) = row.get(3).and_then(HranaCell::as_string_lossless) else {
                        continue;
                    };
                    let to_col = row.get(4).and_then(HranaCell::as_string_lossless);
                    fk_grouped
                        .entry(fk_id)
                        .or_insert_with(|| (ref_tbl, Vec::new()))
                        .1
                        .push((seq, from_col, to_col));
                }
            }
            let mut foreign_keys = Vec::with_capacity(fk_grouped.len());
            for (fk_id, (ref_tbl, mut pairs)) in fk_grouped {
                pairs.sort_by_key(|(seq, _, _)| *seq);
                let mut cols = Vec::with_capacity(pairs.len());
                let mut ref_cols = Vec::with_capacity(pairs.len());
                for (_, fc, tc) in pairs {
                    cols.push(fc);
                    if let Some(rc) = tc {
                        ref_cols.push(rc);
                    }
                }
                foreign_keys.push(ForeignKeyMeta {
                    name: format!("fk_{tname}_{fk_id}"),
                    columns: cols,
                    referenced_table: ref_tbl,
                    referenced_columns: ref_cols,
                });
            }

            let indexes = indexes_by_tidx.remove(&t_idx).unwrap_or_default();
            tables.push(TableMeta {
                name: tname,
                kind: tkind,
                columns,
                indexes,
                foreign_keys,
                parent_table: None,
            });
        }

        Ok(RelationalSchema {
            namespaces: vec![SchemaNamespace {
                name: "main".to_string(),
                tables,
            }],
        })
    }

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let stmts = split_statements(sql, SqlDialect::Sqlite);
        if (self.is_read_only() || ctx.read_only)
            && stmts.iter().any(|s| s.kind != StatementKind::Read)
        {
            return Err(CairnError::read_only_violation(
                "LibSQL Read-Only mode blocks write and DDL statements",
            ));
        }
        if stmts.is_empty() {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: 0,
                elapsed_ms: 0,
            });
        }

        let req_cancel = ctx.cancel.child_token();
        if let Ok(mut map) = self.active_cancels.lock() {
            map.insert(ctx.request_id, req_cancel.clone());
        }

        let started = Instant::now();
        let pipe_res = self.execute_user_pipeline(&stmts, &req_cancel).await;

        if let Ok(mut map) = self.active_cancels.lock() {
            map.remove(&ctx.request_id);
        }

        let results = pipe_res?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let total_affected: u64 = results
            .iter()
            .fold(0u64, |acc, r| acc.saturating_add(r.affected_row_count));
        let last_with_cols = results.into_iter().rev().find(|r| !r.cols.is_empty());

        let Some(res) = last_with_cols else {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: total_affected,
                elapsed_ms,
            });
        };

        let kinds = infer_hrana_column_kinds(&res.cols, &res.rows);
        let fields: Vec<Field> = res
            .cols
            .iter()
            .zip(kinds.iter())
            .map(|((name, _), kind)| Field::new(name, kind.arrow_type(), true))
            .collect();
        let summaries: Vec<ColumnSummary> = res
            .cols
            .iter()
            .zip(kinds.iter())
            .map(|((name, decl), kind)| ColumnSummary {
                name: name.clone(),
                data_type: decl
                    .clone()
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| format!("{:?}", kind.arrow_type())),
                nullable: true,
            })
            .collect();

        let schema = Arc::new(Schema::new(fields));
        let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
        for chunk in res.rows.chunks(STREAM_BATCH_ROWS) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let batch = build_hrana_batch(&schema, &kinds, chunk)?;
            writer.write_batch(&batch)?;
        }
        let handle = writer.finish()?;

        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns: summaries,
            elapsed_ms,
        })
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        if let Ok(map) = self.active_cancels.lock() {
            if let Some(tok) = map.get(&request_id) {
                tok.cancel();
            }
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        _namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let sql = format!(
            "SELECT sql FROM sqlite_master WHERE name = '{}' AND type IN ('table', 'view') LIMIT 1",
            escape_sql_str(table)
        );
        let res = self
            .execute_stateless_pipeline(&[&sql], &ctx.cancel)
            .await?;
        res.first()
            .and_then(|r| r.rows.first())
            .and_then(|row| row.first())
            .and_then(HranaCell::as_string_lossless)
            .ok_or_else(|| CairnError::not_found(format!("LibSQL table `{table}` not found")))
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let res = self
            .execute_stateless_pipeline(&["PRAGMA database_list"], &ctx.cancel)
            .await?;
        let dbs: Vec<String> = res
            .first()
            .map(|r| {
                r.rows
                    .iter()
                    .filter_map(|row| row.get(1).and_then(HranaCell::as_string_lossless))
                    .collect()
            })
            .unwrap_or_else(|| vec!["main".to_string()]);
        Ok(dbs)
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let res = self
            .execute_stateless_pipeline(
                &[
                    "PRAGMA page_count",
                    "PRAGMA page_size",
                    "PRAGMA freelist_count",
                    "PRAGMA journal_mode",
                ],
                &ctx.cancel,
            )
            .await?;
        let get_i64 = |idx: usize, fallback: i64| -> i64 {
            res.get(idx)
                .and_then(|r| r.rows.first())
                .and_then(|row| row.first())
                .and_then(HranaCell::as_i64)
                .unwrap_or(fallback)
        };
        let page_count = get_i64(0, 0);
        let page_size = get_i64(1, 4096);
        let freelist = get_i64(2, 0);
        let journal = res
            .get(3)
            .and_then(|r| r.rows.first())
            .and_then(|row| row.first())
            .and_then(HranaCell::as_string_lossless)
            .unwrap_or_else(|| "wal".to_string());
        let db_kb = (page_count.saturating_mul(page_size).max(0) as f64) / 1024.0;

        Ok(ServerMetricsSnapshot {
            engine: EngineId::Libsql,
            summary: format!("LibSQL ({journal}, {page_count} pages × {page_size}B)"),
            metrics: vec![
                ServerMetricItem {
                    key: "database_size_kb".to_string(),
                    label: "Database Size".to_string(),
                    value: format!("{db_kb:.2}"),
                    unit: Some("KiB".to_string()),
                    category: "storage".to_string(),
                },
                ServerMetricItem {
                    key: "page_count".to_string(),
                    label: "Page Count".to_string(),
                    value: page_count.to_string(),
                    unit: Some("pages".to_string()),
                    category: "storage".to_string(),
                },
                ServerMetricItem {
                    key: "freelist_count".to_string(),
                    label: "Freelist Pages".to_string(),
                    value: freelist.to_string(),
                    unit: None,
                    category: "storage".to_string(),
                },
                ServerMetricItem {
                    key: "journal_mode".to_string(),
                    label: "Journal Mode".to_string(),
                    value: journal,
                    unit: None,
                    category: "engine".to_string(),
                },
            ],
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
        let eqp_sql = format!("EXPLAIN QUERY PLAN {cleaned}");
        let res = self
            .execute_stateless_pipeline(&[&eqp_sql], &ctx.cancel)
            .await?;
        let mut rows = Vec::new();
        if let Some(first) = res.first() {
            for row in &first.rows {
                let id = row.first().and_then(HranaCell::as_i64).unwrap_or(0);
                let parent = row.get(1).and_then(HranaCell::as_i64).unwrap_or(0);
                let notused = row.get(2).and_then(HranaCell::as_i64).unwrap_or(0);
                let detail = row
                    .get(3)
                    .and_then(HranaCell::as_string_lossless)
                    .unwrap_or_default();
                rows.push((id, parent, notused, detail));
            }
        }
        let mut plan = parse_sqlite_explain_rows(&rows, false);
        plan.engine = EngineId::Libsql;
        Ok(plan)
    }

    async fn get_table_info(
        &self,
        ctx: &ExecutionContext,
        _namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<TableInfoSummary> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let meta_sql = format!(
            "SELECT type, sql FROM sqlite_master WHERE name = '{}' AND type IN ('table', 'view') LIMIT 1",
            escape_sql_str(table)
        );
        let count_sql = format!("SELECT COUNT(*) FROM {}", quote_sqlite_ident(table));
        let res = self
            .execute_stateless_pipeline(&[&meta_sql, &count_sql], &ctx.cancel)
            .await?;

        let meta_row = res.first().and_then(|r| r.rows.first());
        let Some(mr) = meta_row else {
            return Err(CairnError::not_found(format!(
                "LibSQL table or view `{table}` not found"
            )));
        };
        let table_type = mr
            .first()
            .and_then(HranaCell::as_string_lossless)
            .unwrap_or_else(|| "table".to_string());
        let ddl = mr.get(1).and_then(HranaCell::as_string_lossless);
        let exact_row_count = res
            .get(1)
            .and_then(|r| r.rows.first())
            .and_then(|row| row.first())
            .and_then(HranaCell::as_i64)
            .and_then(|v| u64::try_from(v).ok());

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: Some("main".to_string()),
            table_type,
            exact_row_count,
            data_size_bytes: None,
            index_size_bytes: None,
            total_size_bytes: None,
            engine_name: Some("LibSQL / Turso".to_string()),
            collation: None,
            comment: None,
            parent_table: None,
            ddl,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_core::EnvironmentTag;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_body(sock: &mut tokio::net::TcpStream) -> Option<String> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let headers = String::from_utf8_lossy(&buf[..header_end]);
        let content_len: usize = headers
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        Some(String::from_utf8_lossy(&buf[header_end..header_end + content_len]).into_owned())
    }

    async fn respond_json(sock: &mut tokio::net::TcpStream, body: &str) {
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    }

    fn ok_exec_json(affected: u64) -> serde_json::Value {
        serde_json::json!({
            "type": "ok",
            "response": {
                "type": "execute",
                "result": {
                    "cols": [],
                    "rows": [],
                    "affected_row_count": affected
                }
            }
        })
    }

    #[test]
    fn sqlite_tx_state_classifier_handles_begin_commit_rollback_and_savepoints() {
        let eval = |cur: bool, sql: &str| {
            let stmts = split_statements(sql, SqlDialect::Sqlite);
            compute_next_sqlite_tx_state(cur, &stmts)
        };
        assert!(eval(false, "BEGIN"));
        assert!(eval(false, "/* start */ BEGIN IMMEDIATE;"));
        assert!(eval(true, "INSERT INTO t VALUES (1)"));
        assert!(eval(true, "ROLLBACK TO SAVEPOINT sp1"));
        assert!(eval(true, "ROLLBACK TRANSACTION TO sp1"));
        assert!(!eval(true, "COMMIT"));
        assert!(!eval(true, "END TRANSACTION"));
        assert!(!eval(true, "ROLLBACK"));
        assert!(!eval(false, "BEGIN; INSERT INTO t VALUES (1); COMMIT;"));
    }

    #[tokio::test]
    async fn libsql_reuses_hrana_baton_and_base_url_across_transaction_until_commit_or_rollback() {
        let primary_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let primary_port = primary_listener.local_addr().unwrap().port();
        let replica_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let replica_port = replica_listener.local_addr().unwrap().port();

        let primary_log: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let replica_log: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));

        let primary_log_bg = Arc::clone(&primary_log);
        let replica_url = format!("http://127.0.0.1:{replica_port}");
        let primary_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = primary_listener.accept().await {
                let log = Arc::clone(&primary_log_bg);
                let redir_url = replica_url.clone();
                tokio::spawn(async move {
                    let Some(body) = read_http_body(&mut sock).await else {
                        return;
                    };
                    let req: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let reqs = req["requests"].as_array().cloned().unwrap_or_default();
                    let has_close = reqs.iter().any(|r| r["type"] == "close");
                    log.lock().unwrap().push(req.clone());

                    let mut results = Vec::new();
                    for r in &reqs {
                        if r["type"] == "close" {
                            results.push(serde_json::json!({ "type": "ok", "response": { "type": "close" } }));
                        } else {
                            let sql = r["stmt"]["sql"].as_str().unwrap_or("");
                            if sql.contains("sqlite_version") {
                                results.push(serde_json::json!({
                                    "type": "ok",
                                    "response": {
                                        "type": "execute",
                                        "result": {
                                            "cols": [{ "name": "v", "decltype": "TEXT" }],
                                            "rows": [[{ "type": "text", "value": "3.46.0" }]],
                                            "affected_row_count": 0
                                        }
                                    }
                                }));
                            } else {
                                results.push(ok_exec_json(0));
                            }
                        }
                    }

                    let resp = if has_close {
                        serde_json::json!({ "baton": null, "results": results })
                    } else {
                        serde_json::json!({
                            "baton": "baton-1",
                            "base_url": redir_url,
                            "results": results
                        })
                    };
                    respond_json(&mut sock, &resp.to_string()).await;
                });
            }
        });

        let replica_log_bg = Arc::clone(&replica_log);
        let replica_task = tokio::spawn(async move {
            let mut seq = 1u64;
            while let Ok((mut sock, _)) = replica_listener.accept().await {
                let log = Arc::clone(&replica_log_bg);
                seq += 1;
                let next_baton = format!("baton-{seq}");
                tokio::spawn(async move {
                    let Some(body) = read_http_body(&mut sock).await else {
                        return;
                    };
                    let req: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let reqs = req["requests"].as_array().cloned().unwrap_or_default();
                    let has_close = reqs.iter().any(|r| r["type"] == "close");
                    log.lock().unwrap().push(req.clone());

                    let mut results = Vec::new();
                    for r in &reqs {
                        if r["type"] == "close" {
                            results.push(serde_json::json!({ "type": "ok", "response": { "type": "close" } }));
                        } else {
                            results.push(ok_exec_json(1));
                        }
                    }
                    let resp = if has_close {
                        serde_json::json!({ "baton": null, "results": results })
                    } else {
                        serde_json::json!({ "baton": next_baton, "results": results })
                    };
                    respond_json(&mut sock, &resp.to_string()).await;
                });
            }
        });

        let spill = std::env::temp_dir().join(format!("cairn-libsql-tx-{}", Uuid::new_v4()));
        let driver = LibsqlDriver::connect(LibsqlConnectOptions {
            url: format!("http://127.0.0.1:{primary_port}"),
            auth_token: None,
            read_only: false,
            tls: TlsConfig::default(),
            spill_dir: Some(spill),
            connect_timeout: Some(Duration::from_secs(5)),
            io_timeout: Some(Duration::from_secs(5)),
        })
        .await
        .unwrap();

        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);

        // 1. BEGIN opens persistent stream without `close` and captures `baton-1` + `base_url`
        driver.execute_query(&ctx, "BEGIN").await.unwrap();
        // 2. DML reuses `baton-1` on redirected `base_url` without closing the stream
        driver
            .execute_query(&ctx, "INSERT INTO t VALUES (1)")
            .await
            .unwrap();
        // 3. Interleaved ping() uses a stateless pipeline and MUST NOT close the user's tx stream
        assert!(driver.ping(&ctx).await.unwrap().ok);
        // 4. Savepoint rollback keeps the transaction open on the same stream
        driver
            .execute_query(&ctx, "ROLLBACK TO SAVEPOINT sp1")
            .await
            .unwrap();
        // 5. COMMIT sends the active baton + `close` on the redirected server
        driver.execute_query(&ctx, "COMMIT").await.unwrap();
        // 6. Post-COMMIT query returns to primary with NO baton and WITH `close`
        driver.execute_query(&ctx, "SELECT 1").await.unwrap();

        // 7. Also verify BEGIN -> INSERT -> ROLLBACK flow
        driver.execute_query(&ctx, "BEGIN").await.unwrap();
        driver
            .execute_query(&ctx, "INSERT INTO t VALUES (2)")
            .await
            .unwrap();
        driver.execute_query(&ctx, "ROLLBACK").await.unwrap();

        let p_reqs = primary_log.lock().unwrap().clone();
        let r_reqs = replica_log.lock().unwrap().clone();

        // Primary saw: connect probe, BEGIN (no close), ping (with close, no baton), SELECT 1 (with close, no baton), second BEGIN (no close)
        let begin_req = p_reqs
            .iter()
            .find(|r| r["requests"][0]["stmt"]["sql"] == "BEGIN")
            .expect("BEGIN request on primary");
        assert!(begin_req.get("baton").is_none());
        assert!(!begin_req["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "close"));

        // Redirected replica saw 5 tx statements:
        // [0] INSERT (baton-1, no close), [1] ROLLBACK TO SAVEPOINT (baton-2, no close), [2] COMMIT (baton-3, WITH close),
        // [3] INSERT (baton-1, no close), [4] ROLLBACK (baton-..., WITH close)
        assert_eq!(r_reqs.len(), 5, "replica requests: {r_reqs:#?}");
        assert_eq!(r_reqs[0]["baton"], "baton-1");
        assert!(!r_reqs[0]["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "close"));
        assert!(r_reqs[1]["baton"].as_str().is_some());
        assert!(!r_reqs[1]["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "close"));
        assert!(r_reqs[2]["baton"].as_str().is_some());
        assert!(r_reqs[2]["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "close"));
        assert_eq!(r_reqs[3]["baton"], "baton-1");
        assert!(r_reqs[4]["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "close"));

        driver.disconnect().await.unwrap();
        primary_task.abort();
        replica_task.abort();
    }
}
