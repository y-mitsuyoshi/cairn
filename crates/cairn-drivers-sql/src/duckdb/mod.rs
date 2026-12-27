//! Pure-Rust DuckDB driver supporting both local DuckDB CLI execution and HTTP/HTTPS endpoints.
//!
//! Features:
//! - Local CLI mode: invokes `duckdb` safely via `tokio::process::Command` with zero shell
//!   interpolation, passing `-readonly` on file-backed databases for true DB-level Read-Only
//!   enforcement, `-json` output mapped into typed Arrow `RecordBatch` (`Int64`, `Float64`,
//!   `Boolean`, `Utf8`), and immediate child-process kill on `CancellationToken` / `cancel_query`.
//! - HTTP endpoint mode: when `endpoint_url` (or `file_path`) starts with `http://` or `https://`,
//!   posts SQL via `cairn-core::HttpClient` (`rustls` + `ring`), enforcing Air-Gap policy for
//!   non-loopback hosts and refusing Bearer auth over plaintext HTTP to non-loopback hosts.
//! - Schema introspection via `information_schema.{tables,columns}` with `PRAGMA show_tables` /
//!   `DESCRIBE` fallback, plus structured `EXPLAIN (FORMAT JSON)` via `parse_duckdb_explain_json`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arrow_array::builder::{BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, enforce_air_gap_policy, ensure_spill_dir, explain_sql_template,
    parse_duckdb_explain_json, parse_text_explain_plan, pid_spill_dir, split_statements,
    ArrowPageWriter, CairnError, CairnResult, ColumnMeta, ColumnSummary, DataSourceDriver,
    EngineId, ExecutionContext, ExplainPlanResult, HealthStatus, HttpClient, HttpClientConfig,
    HttpRequest, HttpScheme, Paradigm, Redactor, RelationalDriver, RelationalExecutionOutcome,
    RelationalSchema, SchemaNamespace, SecretString, SqlDialect, StatementKind, TableMeta,
    DEFAULT_HTTP_IO_TIMEOUT,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::strip_leading_explain_prefix;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
const STREAM_BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CLI_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(120);

/// Connection parameters for DuckDB (local CLI or HTTP/HTTPS endpoint).
#[derive(Clone)]
pub struct DuckDbConnectOptions {
    /// Local `.duckdb` file path or `":memory:"` (defaults to `":memory:"` when omitted).
    /// May also be an `http://` or `https://` URL when `endpoint_url` is unset.
    pub file_path: Option<String>,
    /// Optional DuckDB HTTP/HTTPS endpoint URL (overrides local CLI mode when set).
    pub endpoint_url: Option<String>,
    /// Optional Bearer auth token for HTTP/HTTPS DuckDB proxy endpoints.
    pub auth_token: Option<SecretString>,
    /// Optional explicit path to the `duckdb` CLI binary (defaults to `"duckdb"` on `PATH`).
    pub cli_path: Option<String>,
    pub read_only: bool,
    /// When `true`, blocks outbound non-loopback HTTP/HTTPS DuckDB endpoints.
    pub air_gapped: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
}

impl Default for DuckDbConnectOptions {
    fn default() -> Self {
        Self {
            file_path: Some(":memory:".to_string()),
            endpoint_url: None,
            auth_token: None,
            cli_path: None,
            read_only: false,
            air_gapped: false,
            tls: TlsConfig::default(),
            spill_dir: None,
            connect_timeout: None,
            io_timeout: None,
        }
    }
}

impl fmt::Debug for DuckDbConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DuckDbConnectOptions")
            .field("file_path", &self.file_path)
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("cli_path", &self.cli_path)
            .field("read_only", &self.read_only)
            .field("air_gapped", &self.air_gapped)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

fn is_http_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

/// Returns `true` when `target` denotes an in-memory DuckDB database.
pub fn is_duckdb_memory_target(target: &str) -> bool {
    let t = target.trim();
    t.is_empty() || t.eq_ignore_ascii_case(":memory:")
}

fn build_duckdb_cli_args_with_format(
    db_target: &str,
    read_only: bool,
    sql: &str,
    format_flag: &str,
) -> CairnResult<Vec<String>> {
    let target = db_target.trim();
    let effective_target = if target.is_empty() {
        ":memory:"
    } else {
        target
    };
    if effective_target.contains('\0') {
        return Err(CairnError::invalid_input(
            "DuckDB database path cannot contain NUL bytes",
        ));
    }
    if effective_target.starts_with('-') {
        return Err(CairnError::invalid_input(
            "DuckDB database path must not start with `-`",
        ));
    }
    if sql.contains('\0') {
        return Err(CairnError::invalid_input(
            "DuckDB SQL statement cannot contain NUL bytes",
        ));
    }

    let mut args = Vec::with_capacity(5);
    if read_only && !is_duckdb_memory_target(effective_target) {
        args.push("-readonly".to_string());
    }
    args.push(format_flag.to_string());
    args.push(effective_target.to_string());
    args.push("-c".to_string());
    args.push(sql.to_string());
    Ok(args)
}

/// Build safe, shell-free CLI arguments for invoking `duckdb`.
///
/// - Rejects NUL bytes in `db_target` or `sql`, and rejects `db_target` starting with `'-'` to
///   prevent CLI option injection.
/// - Passes `-readonly` for file-backed databases whenever `read_only == true`.
/// - Uses `-json` output and `-c <sql>` as discrete argv elements.
pub fn build_duckdb_cli_args(
    db_target: &str,
    read_only: bool,
    sql: &str,
) -> CairnResult<Vec<String>> {
    build_duckdb_cli_args_with_format(db_target, read_only, sql, "-json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuckArrowKind {
    Unknown,
    Bool,
    Int64,
    Float64,
    Utf8,
}

impl DuckArrowKind {
    fn merge(self, val: &serde_json::Value) -> Self {
        match val {
            serde_json::Value::Null => self,
            serde_json::Value::Bool(_) => match self {
                Self::Unknown | Self::Bool => Self::Bool,
                _ => Self::Utf8,
            },
            serde_json::Value::Number(num) => {
                let is_int = num.is_i64();
                match (self, is_int) {
                    (Self::Unknown, true) | (Self::Int64, true) => Self::Int64,
                    (Self::Unknown, false) | (Self::Float64, _) | (Self::Int64, false) => {
                        Self::Float64
                    }
                    _ => Self::Utf8,
                }
            }
            serde_json::Value::String(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_) => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Bool => DataType::Boolean,
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Unknown | Self::Utf8 => DataType::Utf8,
        }
    }

    fn display_type(self) -> &'static str {
        match self {
            Self::Bool => "BOOLEAN",
            Self::Int64 => "BIGINT",
            Self::Float64 => "DOUBLE",
            Self::Unknown | Self::Utf8 => "VARCHAR",
        }
    }
}

fn arrow_type_from_duckdb_type(duck_type: &str) -> DataType {
    let upper = duck_type.trim().to_ascii_uppercase();
    let base = upper.split('(').next().unwrap_or(&upper).trim();
    match base {
        "BOOLEAN" | "BOOL" => DataType::Boolean,
        "TINYINT" | "INT1" | "SMALLINT" | "INT2" | "SHORT" | "INTEGER" | "INT4" | "INT"
        | "SIGNED" | "BIGINT" | "INT8" | "LONG" => DataType::Int64,
        "FLOAT" | "FLOAT4" | "REAL" | "DOUBLE" | "FLOAT8" => DataType::Float64,
        _ => DataType::Utf8,
    }
}

/// Extract column metadata embedded in an HTTP JSON response envelope such as
/// `{"columns":[{"name":"id","type":"INTEGER"}],"rows":[]}` or `{"meta":[...],"data":[]}`
/// so 0-row HTTP responses preserve column names and types without an extra round-trip.
fn extract_columns_from_json_metadata(raw: &str) -> Option<(Arc<Schema>, Vec<ColumnSummary>)> {
    let val: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let meta_arr = obj
        .get("columns")
        .or_else(|| obj.get("meta"))
        .and_then(serde_json::Value::as_array)?;
    if meta_arr.is_empty() {
        return None;
    }

    let mut fields = Vec::with_capacity(meta_arr.len());
    let mut summaries = Vec::with_capacity(meta_arr.len());
    for (idx, item) in meta_arr.iter().enumerate() {
        let (name, dtype, nullable) = match item {
            serde_json::Value::String(s) => (s.clone(), "VARCHAR".to_string(), true),
            serde_json::Value::Object(m) => {
                let name = m
                    .get("name")
                    .or_else(|| m.get("column_name"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("col_{idx}"));
                let dtype = m
                    .get("type")
                    .or_else(|| m.get("column_type"))
                    .or_else(|| m.get("data_type"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "VARCHAR".to_string());
                let nullable = m
                    .get("nullable")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                (name, dtype, nullable)
            }
            _ => continue,
        };
        fields.push(Field::new(
            &name,
            arrow_type_from_duckdb_type(&dtype),
            nullable,
        ));
        summaries.push(ColumnSummary {
            name,
            data_type: dtype,
            nullable,
        });
    }

    if fields.is_empty() {
        None
    } else {
        Some((Arc::new(Schema::new(fields)), summaries))
    }
}

/// Parse DuckDB JSON output (single JSON array, concatenated multi-line JSON arrays from
/// multi-statement scripts like `BEGIN; ...; SELECT ...; COMMIT;`, `{"data":[...]}`,
/// `{"rows":[...]}`, or NDJSON lines of objects) into a vector of JSON row maps.
pub fn parse_duckdb_json_rows(
    raw: &str,
) -> CairnResult<Vec<serde_json::Map<String, serde_json::Value>>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut saw_array = false;
    let mut last_non_empty_array_rows: Option<Vec<serde_json::Map<String, serde_json::Value>>> =
        None;
    let mut collected_rows: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();

    for value_res in serde_json::Deserializer::from_str(trimmed).into_iter::<serde_json::Value>() {
        let val = value_res
            .map_err(|e| CairnError::protocol(format!("invalid DuckDB JSON output: {e}")))?;
        let is_array = matches!(val, serde_json::Value::Array(_));
        let extracted = extract_rows_from_json_value(val)?;
        if is_array {
            saw_array = true;
            if !extracted.is_empty() {
                last_non_empty_array_rows = Some(extracted);
            }
        } else {
            collected_rows.extend(extracted);
        }
    }

    if saw_array {
        Ok(last_non_empty_array_rows.unwrap_or_default())
    } else {
        Ok(collected_rows)
    }
}

fn extract_rows_from_json_value(
    val: serde_json::Value,
) -> CairnResult<Vec<serde_json::Map<String, serde_json::Value>>> {
    match val {
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    serde_json::Value::Object(map) => out.push(map),
                    other => {
                        let mut m = serde_json::Map::new();
                        m.insert("value".to_string(), other);
                        out.push(m);
                    }
                }
            }
            Ok(out)
        }
        serde_json::Value::Object(mut obj) => {
            if let Some(serde_json::Value::Array(items)) =
                obj.remove("data").or_else(|| obj.remove("rows"))
            {
                return extract_rows_from_json_value(serde_json::Value::Array(items));
            }
            Ok(vec![obj])
        }
        serde_json::Value::Null => Ok(Vec::new()),
        other => {
            let mut m = serde_json::Map::new();
            m.insert("value".to_string(), other);
            Ok(vec![m])
        }
    }
}

type DuckArrowLayout = (
    Arc<Schema>,
    Vec<ColumnSummary>,
    Vec<String>,
    Vec<DuckArrowKind>,
);

fn infer_duckdb_arrow_layout(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> DuckArrowLayout {
    let mut col_names: Vec<String> = Vec::new();
    let mut col_kinds: HashMap<String, DuckArrowKind> = HashMap::new();

    for row in rows {
        for (k, v) in row {
            if !col_kinds.contains_key(k) {
                col_names.push(k.clone());
                col_kinds.insert(k.clone(), DuckArrowKind::Unknown);
            }
            if let Some(kind) = col_kinds.get_mut(k) {
                *kind = kind.merge(v);
            }
        }
    }

    let mut fields = Vec::with_capacity(col_names.len());
    let mut summaries = Vec::with_capacity(col_names.len());
    let mut ordered_kinds = Vec::with_capacity(col_names.len());

    for name in &col_names {
        let kind = col_kinds.get(name).copied().unwrap_or(DuckArrowKind::Utf8);
        fields.push(Field::new(name, kind.arrow_type(), true));
        summaries.push(ColumnSummary {
            name: name.clone(),
            data_type: kind.display_type().to_string(),
            nullable: true,
        });
        ordered_kinds.push(kind);
    }

    let schema = Arc::new(Schema::new(fields));
    (schema, summaries, col_names, ordered_kinds)
}

fn build_duckdb_batch_for_layout(
    schema: &Arc<Schema>,
    col_names: &[String],
    ordered_kinds: &[DuckArrowKind],
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(col_names.len());

    for (name, &kind) in col_names.iter().zip(ordered_kinds.iter()) {
        let array: ArrayRef = match kind {
            DuckArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match row.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected DuckDB BOOLEAN value for `{name}`: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DuckArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_i64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "DuckDB INT64 overflow for `{name}`: {num}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected DuckDB INT64 value for `{name}`: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DuckArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(name) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_f64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "DuckDB FLOAT64 invalid value for `{name}`: {num}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected DuckDB FLOAT64 value for `{name}`: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DuckArrowKind::Unknown | DuckArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(name) {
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

/// Convert parsed DuckDB JSON row objects into an Arrow `RecordBatch`, preserving `Int64`,
/// `Float64`, `Boolean`, and `Utf8` column types.
pub fn duckdb_json_rows_to_arrow(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> CairnResult<(Arc<Schema>, Vec<ColumnSummary>, RecordBatch)> {
    let (schema, summaries, col_names, ordered_kinds) = infer_duckdb_arrow_layout(rows);
    let batch = build_duckdb_batch_for_layout(&schema, &col_names, &ordered_kinds, rows)?;
    Ok((schema, summaries, batch))
}

fn quote_duckdb_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn escape_sql_literal(val: &str) -> String {
    val.replace('\'', "''")
}

fn map_duckdb_error(raw: &str, status: Option<u16>) -> CairnError {
    let clean = Redactor::redact(raw.trim());
    let lower = clean.to_ascii_lowercase();
    if lower.contains("read-only")
        || lower.contains("readonly")
        || lower.contains("cannot execute statement of type")
    {
        return CairnError::read_only_violation(clean);
    }
    if matches!(status, Some(401 | 403)) {
        return CairnError::auth_failed(format!("DuckDB HTTP {}: {clean}", status.unwrap_or(401)));
    }
    if let Some(code) = status {
        return CairnError::protocol(format!("DuckDB HTTP {code}: {clean}"));
    }
    CairnError::protocol(format!("DuckDB query error: {clean}"))
}

enum DuckDbBackend {
    LocalCli {
        cli_path: String,
        db_target: String,
        display_target: String,
        ephemeral_db_path: Option<PathBuf>,
        io_timeout: Duration,
    },
    HttpEndpoint {
        client: HttpClient,
        base_path: String,
        endpoint_url: String,
        auth_token: Option<SecretString>,
    },
}

fn cleanup_ephemeral_duckdb_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    let mut wal = path.as_os_str().to_os_string();
    wal.push(".wal");
    let _ = std::fs::remove_file(PathBuf::from(wal));
}

/// Pure-Rust DuckDB driver supporting local `duckdb` CLI and HTTP/HTTPS endpoints.
pub struct DuckDbDriver {
    backend: DuckDbBackend,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    active_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl DuckDbDriver {
    /// Connect to a local DuckDB database via CLI or to a DuckDB HTTP/HTTPS endpoint.
    pub async fn connect(opts: DuckDbConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let explicit_endpoint = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let file_as_endpoint = opts
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| is_http_endpoint(s));

        let spill_dir = opts.spill_dir.unwrap_or_else(default_spill_dir);

        let backend = if let Some(endpoint) = explicit_endpoint.or(file_as_endpoint) {
            enforce_air_gap_policy(opts.air_gapped, endpoint)?;
            let (mut cfg, base_path) = HttpClientConfig::from_url(endpoint)?;

            let has_token = opts
                .auth_token
                .as_ref()
                .is_some_and(|t| !t.expose().trim().is_empty());
            if has_token && matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
                return Err(CairnError::tls(
                    "DuckDB Bearer token cannot be sent over plaintext HTTP to non-loopback hosts",
                ));
            }

            cfg.tls = TlsConfig {
                enabled: matches!(cfg.scheme, HttpScheme::Https),
                ..opts.tls.clone()
            };
            cfg.connect_timeout = opts
                .connect_timeout
                .filter(|d| !d.is_zero())
                .unwrap_or(DEFAULT_CONNECT_TIMEOUT);
            cfg.io_timeout = opts
                .io_timeout
                .filter(|d| !d.is_zero())
                .unwrap_or(DEFAULT_HTTP_IO_TIMEOUT);

            let client = HttpClient::new(cfg)?;
            DuckDbBackend::HttpEndpoint {
                client,
                base_path,
                endpoint_url: endpoint.to_string(),
                auth_token: opts.auth_token,
            }
        } else {
            let requested_target = opts
                .file_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(":memory:")
                .to_string();
            // Validate target up front.
            let _ = build_duckdb_cli_args(&requested_target, opts.read_only, "SELECT 1")?;

            // For read-write `:memory:` sessions, back the session with a private per-PID
            // ephemeral `.duckdb` file (deleted on disconnect/Drop) so tables and data
            // created in one query persist across subsequent queries in the same session.
            let (db_target, display_target, ephemeral_db_path) =
                if is_duckdb_memory_target(&requested_target) && !opts.read_only {
                    ensure_spill_dir(&spill_dir)?;
                    let pid_dir = pid_spill_dir(&spill_dir);
                    if pid_dir != spill_dir {
                        ensure_spill_dir(&pid_dir)?;
                    }
                    let eph = pid_dir.join(format!("cairn-duckdb-{}.duckdb", Uuid::new_v4()));
                    (
                        eph.to_string_lossy().into_owned(),
                        ":memory: (session-scoped)".to_string(),
                        Some(eph),
                    )
                } else {
                    (requested_target.clone(), requested_target, None)
                };

            let cli_path = opts
                .cli_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("duckdb")
                .to_string();
            let io_timeout = opts
                .io_timeout
                .filter(|d| !d.is_zero())
                .unwrap_or(DEFAULT_CLI_TIMEOUT);
            DuckDbBackend::LocalCli {
                cli_path,
                db_target,
                display_target,
                ephemeral_db_path,
                io_timeout,
            }
        };

        let driver = Self {
            backend,
            spill_dir,
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
        };

        // Lightweight connectivity probe
        let cancel = CancellationToken::new();
        let _ = driver
            .run_sql_raw("SELECT version() AS version", true, &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    fn enforce_read_only_sql(sql: &str) -> CairnResult<()> {
        let stmts = split_statements(sql, SqlDialect::DuckDb);
        for stmt in &stmts {
            if stmt.kind != StatementKind::Read {
                return Err(CairnError::read_only_violation(format!(
                    "DuckDB read-only mode blocks {:?} statement (`{}`)",
                    stmt.kind,
                    stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                )));
            }
        }
        Ok(())
    }

    async fn run_sql_raw(
        &self,
        sql: &str,
        enforce_ro: bool,
        cancel: &CancellationToken,
    ) -> CairnResult<String> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if enforce_ro {
            Self::enforce_read_only_sql(sql)?;
        }

        match &self.backend {
            DuckDbBackend::LocalCli {
                cli_path,
                db_target,
                ephemeral_db_path,
                io_timeout,
                ..
            } => {
                // Before the first write creates an ephemeral session file, run read-only
                // probes against `:memory:` so `-readonly` does not fail on a nonexistent file.
                let effective_target =
                    if enforce_ro && ephemeral_db_path.as_ref().is_some_and(|p| !p.exists()) {
                        ":memory:"
                    } else {
                        db_target.as_str()
                    };
                let args = build_duckdb_cli_args(effective_target, enforce_ro, sql)?;
                let mut cmd = Command::new(cli_path);
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(windows)]
                {
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }

                let mut child = cmd.spawn().map_err(|err| {
                    if err.kind() == std::io::ErrorKind::NotFound {
                        CairnError::unsupported(format!(
                            "DuckDB CLI (`{cli_path}`) was not found on PATH. Install DuckDB CLI (https://duckdb.org/docs/installation/) or connect via a DuckDB HTTP endpoint URL (`http://` or `https://`)."
                        ))
                    } else {
                        CairnError::io(err)
                    }
                })?;

                let mut stdout_pipe = child
                    .stdout
                    .take()
                    .ok_or_else(|| CairnError::internal("DuckDB CLI stdout pipe unavailable"))?;
                let mut stderr_pipe = child
                    .stderr
                    .take()
                    .ok_or_else(|| CairnError::internal("DuckDB CLI stderr pipe unavailable"))?;

                let read_out = async {
                    let mut out = Vec::new();
                    let mut limited = (&mut stdout_pipe).take((MAX_CLI_OUTPUT_BYTES + 1) as u64);
                    limited
                        .read_to_end(&mut out)
                        .await
                        .map_err(CairnError::io)?;
                    if out.len() > MAX_CLI_OUTPUT_BYTES {
                        return Err(CairnError::protocol(format!(
                            "DuckDB CLI output exceeded {} MiB safety limit",
                            MAX_CLI_OUTPUT_BYTES / (1024 * 1024)
                        )));
                    }
                    Ok::<Vec<u8>, CairnError>(out)
                };
                let read_err = async {
                    let mut err_buf = Vec::new();
                    let mut limited = (&mut stderr_pipe).take(256 * 1024);
                    let _ = limited.read_to_end(&mut err_buf).await;
                    Ok::<Vec<u8>, CairnError>(err_buf)
                };

                let io_fut = async {
                    let (stdout_bytes, stderr_bytes) = tokio::try_join!(read_out, read_err)?;
                    let status = child.wait().await.map_err(CairnError::io)?;
                    Ok::<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CairnError>((
                        status,
                        stdout_bytes,
                        stderr_bytes,
                    ))
                };

                let (status, stdout_bytes, stderr_bytes) = tokio::select! {
                    () = cancel.cancelled() => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        return Err(CairnError::Cancelled);
                    }
                    res = tokio::time::timeout(*io_timeout, io_fut) => match res {
                        Ok(inner) => inner?,
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err(CairnError::timeout(format!(
                                "DuckDB CLI query timed out after {}s",
                                io_timeout.as_secs()
                            )));
                        }
                    }
                };

                if !status.success() {
                    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
                    let stdout_text = String::from_utf8_lossy(&stdout_bytes);
                    let msg = if !stderr_text.trim().is_empty() {
                        stderr_text.as_ref()
                    } else {
                        stdout_text.as_ref()
                    };
                    return Err(map_duckdb_error(msg, None));
                }

                Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
            }
            DuckDbBackend::HttpEndpoint {
                client,
                base_path,
                auth_token,
                ..
            } => {
                let path = if base_path.is_empty() {
                    "/".to_string()
                } else {
                    base_path.clone()
                };
                let mut req = HttpRequest::post(path)
                    .header("Content-Type", "text/plain; charset=utf-8")
                    .header("Accept", "application/json")
                    .body(sql.as_bytes().to_vec());
                if enforce_ro {
                    req = req.header("X-DuckDB-Read-Only", "true");
                }
                if let Some(tok) = auth_token
                    .as_ref()
                    .map(SecretString::expose)
                    .filter(|t| !t.trim().is_empty())
                {
                    if matches!(client.config().scheme, HttpScheme::Https)
                        || client.config().is_loopback_host()
                    {
                        req = req.header("Authorization", format!("Bearer {tok}"));
                    }
                }

                let resp = client.send(&req, cancel).await?;
                let text = resp.body_string_lossy();
                if !resp.is_success() {
                    return Err(map_duckdb_error(&text, Some(resp.status)));
                }
                Ok(text)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_local_cli_streaming_to_arrow(
        &self,
        cli_path: &str,
        db_target: &str,
        ephemeral_db_path: Option<&Path>,
        io_timeout: Duration,
        sql: &str,
        enforce_ro: bool,
        is_read: bool,
        started: Instant,
        cancel: &CancellationToken,
    ) -> CairnResult<RelationalExecutionOutcome> {
        let effective_target = if enforce_ro && ephemeral_db_path.is_some_and(|p| !p.exists()) {
            ":memory:"
        } else {
            db_target
        };
        let args =
            build_duckdb_cli_args_with_format(effective_target, enforce_ro, sql, "-jsonlines")?;
        let mut cmd = Command::new(cli_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CairnError::unsupported(format!(
                    "DuckDB CLI (`{cli_path}`) was not found on PATH. Install DuckDB CLI (https://duckdb.org/docs/installation/) or connect via a DuckDB HTTP endpoint URL (`http://` or `https://`)."
                ))
            } else {
                CairnError::io(err)
            }
        })?;

        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| CairnError::internal("DuckDB CLI stdout pipe unavailable"))?;
        let mut stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| CairnError::internal("DuckDB CLI stderr pipe unavailable"))?;

        let spill_dir = self.spill_dir.clone();
        let stream_fut = async {
            let mut lines = BufReader::with_capacity(32 * 1024, stdout_pipe).lines();
            let err_task = async {
                let mut err_buf = Vec::new();
                let mut limited = (&mut stderr_pipe).take(256 * 1024);
                let _ = limited.read_to_end(&mut err_buf).await;
                err_buf
            };

            let read_stream = async {
                let mut chunk: Vec<serde_json::Map<String, serde_json::Value>> =
                    Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
                let mut chunk_bytes: usize = 0;
                let mut writer: Option<ArrowPageWriter> = None;
                let mut layout: Option<DuckArrowLayout> = None;
                let mut total_rows_seen: u64 = 0;

                while let Some(line) = lines.next_line().await.map_err(CairnError::io)? {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let line_bytes = trimmed.len();
                    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
                        CairnError::protocol(format!("invalid DuckDB JSONL output: {e}"))
                    })?;
                    let row_maps = extract_rows_from_json_value(val)?;
                    let per_row_bytes = (line_bytes / row_maps.len().max(1)).max(32);
                    for row in row_maps {
                        total_rows_seen = total_rows_seen.saturating_add(1);
                        chunk_bytes = chunk_bytes.saturating_add(per_row_bytes);
                        chunk.push(row);
                        if chunk.len() >= STREAM_BATCH_ROWS || chunk_bytes >= STREAM_BATCH_MAX_BYTES
                        {
                            let (schema, _, col_names, ordered_kinds) = match layout.as_ref() {
                                Some(l) => l,
                                None => {
                                    let inferred = infer_duckdb_arrow_layout(&chunk);
                                    writer = Some(ArrowPageWriter::create(
                                        &spill_dir,
                                        Arc::clone(&inferred.0),
                                    )?);
                                    layout = Some(inferred);
                                    layout.as_ref().ok_or_else(|| {
                                        CairnError::internal("duckdb layout uninitialized")
                                    })?
                                }
                            };
                            let batch = build_duckdb_batch_for_layout(
                                schema,
                                col_names,
                                ordered_kinds,
                                &chunk,
                            )?;
                            if let Some(w) = writer.as_mut() {
                                w.write_batch(&batch)?;
                            }
                            chunk.clear();
                            chunk_bytes = 0;
                        }
                    }
                }

                Ok::<_, CairnError>((chunk, writer, layout, total_rows_seen))
            };

            let (stream_res, stderr_bytes) = tokio::join!(read_stream, err_task);
            let status = child.wait().await.map_err(CairnError::io)?;
            if !status.success() {
                let stderr_text = String::from_utf8_lossy(&stderr_bytes);
                return Err(map_duckdb_error(&stderr_text, None));
            }
            stream_res
        };

        let (chunk, mut writer, mut layout, total_rows_seen) = tokio::select! {
            () = cancel.cancelled() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(CairnError::Cancelled);
            }
            res = tokio::time::timeout(io_timeout, stream_fut) => match res {
                Ok(inner) => inner?,
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(CairnError::timeout(format!(
                        "DuckDB CLI query timed out after {}s",
                        io_timeout.as_secs()
                    )));
                }
            }
        };

        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if total_rows_seen == 0 && !is_read {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: 0,
                elapsed_ms,
            });
        }
        if !is_read && total_rows_seen == 1 && writer.is_none() && chunk.len() == 1 {
            if let Some(count_val) = chunk[0]
                .get("Count")
                .or_else(|| chunk[0].get("count"))
                .and_then(serde_json::Value::as_u64)
            {
                if chunk[0].len() == 1 {
                    return Ok(RelationalExecutionOutcome::Affected {
                        rows_affected: count_val,
                        elapsed_ms,
                    });
                }
            }
        }

        if !chunk.is_empty() {
            if layout.is_none() {
                let inferred = infer_duckdb_arrow_layout(&chunk);
                writer = Some(ArrowPageWriter::create(
                    &self.spill_dir,
                    Arc::clone(&inferred.0),
                )?);
                layout = Some(inferred);
            }
            if let (Some((schema, _, col_names, ordered_kinds)), Some(w)) =
                (layout.as_ref(), writer.as_mut())
            {
                let batch =
                    build_duckdb_batch_for_layout(schema, col_names, ordered_kinds, &chunk)?;
                w.write_batch(&batch)?;
            }
        }

        let (columns, handle) = match (layout, writer) {
            (Some((_, cols, _, _)), Some(w)) => (cols, w.finish()?),
            _ => {
                let (schema, cols) = if is_read {
                    self.describe_zero_row_query_schema(sql, enforce_ro, cancel)
                        .await
                        .unwrap_or_else(|| (Arc::new(Schema::empty()), Vec::new()))
                } else {
                    (Arc::new(Schema::empty()), Vec::new())
                };
                let w = ArrowPageWriter::create(&self.spill_dir, schema)?;
                (cols, w.finish()?)
            }
        };

        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns,
            elapsed_ms,
        })
    }

    /// Resolve column metadata for a 0-row `SELECT`/`WITH`/`VALUES`/`FROM`/`TABLE` query
    /// via DuckDB `DESCRIBE <query>` so empty result sets preserve column names and types.
    async fn describe_zero_row_query_schema(
        &self,
        sql: &str,
        enforce_ro: bool,
        cancel: &CancellationToken,
    ) -> Option<(Arc<Schema>, Vec<ColumnSummary>)> {
        let stmts = split_statements(sql, SqlDialect::DuckDb);
        let last_read = stmts.iter().rev().find(|s| s.kind == StatementKind::Read)?;
        let kw = last_read.first_keyword.as_deref()?.to_ascii_uppercase();
        if !matches!(
            kw.as_str(),
            "SELECT" | "WITH" | "VALUES" | "FROM" | "TABLE" | "PIVOT" | "UNPIVOT"
        ) {
            return None;
        }
        let clean = last_read.raw_slice.trim().trim_end_matches(';').trim();
        if clean.is_empty() {
            return None;
        }
        let desc_sql = format!("DESCRIBE {clean}");
        let desc_rows = self.query_rows(&desc_sql, enforce_ro, cancel).await.ok()?;
        if desc_rows.is_empty() {
            return None;
        }

        let mut fields = Vec::with_capacity(desc_rows.len());
        let mut summaries = Vec::with_capacity(desc_rows.len());
        for row in desc_rows {
            let Some(name) = Self::json_row_str(&row, &["column_name", "Field", "name"]) else {
                continue;
            };
            let dtype = Self::json_row_str(&row, &["column_type", "Type", "type"])
                .unwrap_or_else(|| "VARCHAR".to_string());
            let nullable = Self::json_row_str(&row, &["null", "Null"])
                .map(|s| !s.eq_ignore_ascii_case("NO") && !s.eq_ignore_ascii_case("FALSE"))
                .unwrap_or(true);
            fields.push(Field::new(
                &name,
                arrow_type_from_duckdb_type(&dtype),
                nullable,
            ));
            summaries.push(ColumnSummary {
                name,
                data_type: dtype,
                nullable,
            });
        }
        if fields.is_empty() {
            None
        } else {
            Some((Arc::new(Schema::new(fields)), summaries))
        }
    }

    async fn query_rows(
        &self,
        sql: &str,
        enforce_ro: bool,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<serde_json::Map<String, serde_json::Value>>> {
        let raw = self.run_sql_raw(sql, enforce_ro, cancel).await?;
        parse_duckdb_json_rows(&raw)
    }

    fn json_row_str(
        row: &serde_json::Map<String, serde_json::Value>,
        keys: &[&str],
    ) -> Option<String> {
        for key in keys {
            if let Some(val) = row.get(*key) {
                match val {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(s) if !s.is_empty() => return Some(s.clone()),
                    other => return Some(other.to_string()),
                }
            }
        }
        None
    }
}

#[async_trait]
impl DataSourceDriver for DuckDbDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::DuckDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let rows = self
            .query_rows("SELECT version() AS version", true, &ctx.cancel)
            .await?;
        let ver = rows
            .first()
            .and_then(|r| Self::json_row_str(r, &["version", "VERSION"]))
            .unwrap_or_else(|| "unknown".to_string());
        let mode_label = match &self.backend {
            DuckDbBackend::LocalCli { display_target, .. } => {
                format!("local CLI ({display_target})")
            }
            DuckDbBackend::HttpEndpoint { endpoint_url, .. } => {
                format!("HTTP ({endpoint_url})")
            }
        };
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("DuckDB {ver}")),
            detail: Some(if self.is_read_only() {
                format!("{mode_label}, read-only")
            } else {
                format!("{mode_label}, read-write")
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let cancels: Vec<CancellationToken> = self
            .active_cancels
            .lock()
            .map(|mut g| g.drain().map(|(_, t)| t).collect())
            .unwrap_or_default();
        for tok in cancels {
            tok.cancel();
        }
        if let DuckDbBackend::LocalCli {
            ephemeral_db_path: Some(path),
            ..
        } = &self.backend
        {
            cleanup_ephemeral_duckdb_files(path);
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

impl Drop for DuckDbDriver {
    fn drop(&mut self) {
        if let DuckDbBackend::LocalCli {
            ephemeral_db_path: Some(path),
            ..
        } = &self.backend
        {
            cleanup_ephemeral_duckdb_files(path);
        }
    }
}

#[async_trait]
impl RelationalDriver for DuckDbDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::DuckDb
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let tables_sql = "SELECT table_schema, table_name, table_type \
                          FROM information_schema.tables \
                          WHERE table_schema NOT IN ('information_schema', 'pg_catalog') \
                          ORDER BY table_schema, table_name";
        let cols_sql =
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, column_default \
                        FROM information_schema.columns \
                        WHERE table_schema NOT IN ('information_schema', 'pg_catalog') \
                        ORDER BY table_schema, table_name, ordinal_position";

        if let (Ok(table_rows), Ok(col_rows)) = (
            self.query_rows(tables_sql, true, &ctx.cancel).await,
            self.query_rows(cols_sql, true, &ctx.cancel).await,
        ) {
            if !table_rows.is_empty() {
                let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
                for r in col_rows {
                    let schema_name = Self::json_row_str(&r, &["table_schema", "TABLE_SCHEMA"])
                        .unwrap_or_else(|| "main".to_string());
                    let Some(table_name) = Self::json_row_str(&r, &["table_name", "TABLE_NAME"])
                    else {
                        continue;
                    };
                    let Some(col_name) = Self::json_row_str(&r, &["column_name", "COLUMN_NAME"])
                    else {
                        continue;
                    };
                    let data_type = Self::json_row_str(&r, &["data_type", "DATA_TYPE"])
                        .unwrap_or_else(|| "VARCHAR".to_string());
                    let nullable = Self::json_row_str(&r, &["is_nullable", "IS_NULLABLE"])
                        .map(|s| !s.eq_ignore_ascii_case("NO") && !s.eq_ignore_ascii_case("FALSE"))
                        .unwrap_or(true);
                    let default_expr =
                        Self::json_row_str(&r, &["column_default", "COLUMN_DEFAULT"]);
                    cols_by_table
                        .entry((schema_name, table_name))
                        .or_default()
                        .push(ColumnMeta {
                            name: col_name,
                            data_type,
                            nullable,
                            is_primary_key: false,
                            default_expr,
                        });
                }

                let mut ns_map: BTreeMap<String, Vec<TableMeta>> = BTreeMap::new();
                for r in table_rows {
                    let schema_name = Self::json_row_str(&r, &["table_schema", "TABLE_SCHEMA"])
                        .unwrap_or_else(|| "main".to_string());
                    let Some(table_name) = Self::json_row_str(&r, &["table_name", "TABLE_NAME"])
                    else {
                        continue;
                    };
                    let raw_type = Self::json_row_str(&r, &["table_type", "TABLE_TYPE"])
                        .unwrap_or_default()
                        .to_ascii_uppercase();
                    let kind = if raw_type.contains("VIEW") {
                        "view".to_string()
                    } else {
                        "table".to_string()
                    };
                    let columns = cols_by_table
                        .remove(&(schema_name.clone(), table_name.clone()))
                        .unwrap_or_default();
                    ns_map.entry(schema_name).or_default().push(TableMeta {
                        name: table_name,
                        kind,
                        columns,
                        indexes: Vec::new(),
                        foreign_keys: Vec::new(),
                        parent_table: None,
                    });
                }

                let namespaces = ns_map
                    .into_iter()
                    .map(|(name, tables)| SchemaNamespace { name, tables })
                    .collect();
                return Ok(RelationalSchema { namespaces });
            }
        }

        // Fallback: PRAGMA show_tables + DESCRIBE <table>
        let show_rows = self
            .query_rows("PRAGMA show_tables", true, &ctx.cancel)
            .await?;
        let mut tables = Vec::with_capacity(show_rows.len());
        for row in show_rows {
            let Some(table_name) = Self::json_row_str(&row, &["name", "table_name"]) else {
                continue;
            };
            let desc_sql = format!("DESCRIBE {}", quote_duckdb_ident(&table_name));
            let desc_rows = self
                .query_rows(&desc_sql, true, &ctx.cancel)
                .await
                .unwrap_or_default();
            let mut columns = Vec::with_capacity(desc_rows.len());
            for c in desc_rows {
                let Some(cname) = Self::json_row_str(&c, &["column_name", "Field", "name"]) else {
                    continue;
                };
                let dtype = Self::json_row_str(&c, &["column_type", "Type", "type"])
                    .unwrap_or_else(|| "VARCHAR".to_string());
                let nullable = Self::json_row_str(&c, &["null", "Null"])
                    .map(|s| !s.eq_ignore_ascii_case("NO") && !s.eq_ignore_ascii_case("FALSE"))
                    .unwrap_or(true);
                let is_pk = Self::json_row_str(&c, &["key", "Key"])
                    .is_some_and(|k| k.eq_ignore_ascii_case("PRI"));
                let default_expr = Self::json_row_str(&c, &["default", "Default"]);
                columns.push(ColumnMeta {
                    name: cname,
                    data_type: dtype,
                    nullable,
                    is_primary_key: is_pk,
                    default_expr,
                });
            }
            tables.push(TableMeta {
                name: table_name,
                kind: "table".to_string(),
                columns,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                parent_table: None,
            });
        }

        let namespaces = if tables.is_empty() {
            Vec::new()
        } else {
            vec![SchemaNamespace {
                name: "main".to_string(),
                tables,
            }]
        };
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
        if effective_ro {
            Self::enforce_read_only_sql(sql)?;
        }

        let req_cancel = ctx.cancel.child_token();
        if let Ok(mut guard) = self.active_cancels.lock() {
            guard.insert(ctx.request_id, req_cancel.clone());
        }

        let started = Instant::now();
        let stmts = split_statements(sql, SqlDialect::DuckDb);
        let is_read = stmts.is_empty() || stmts.iter().all(|s| s.kind == StatementKind::Read);

        // Stream single-statement local CLI queries via `-jsonlines` in O(1 batch) memory;
        // multi-statement / transactional scripts (`BEGIN; ...; COMMIT;`) run atomically in
        // a single `-json` CLI invocation so per-statement result arrays remain cleanly separated.
        if stmts.len() <= 1 {
            if let DuckDbBackend::LocalCli {
                cli_path,
                db_target,
                ephemeral_db_path,
                io_timeout,
                ..
            } = &self.backend
            {
                let res = self
                    .run_local_cli_streaming_to_arrow(
                        cli_path,
                        db_target,
                        ephemeral_db_path.as_deref(),
                        *io_timeout,
                        sql,
                        effective_ro,
                        is_read,
                        started,
                        &req_cancel,
                    )
                    .await;
                if let Ok(mut guard) = self.active_cancels.lock() {
                    guard.remove(&ctx.request_id);
                }
                return res;
            }
        }

        let raw_result = self.run_sql_raw(sql, effective_ro, &req_cancel).await;

        if let Ok(mut guard) = self.active_cancels.lock() {
            guard.remove(&ctx.request_id);
        }

        let raw = raw_result?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let rows = parse_duckdb_json_rows(&raw)?;
        if rows.is_empty() && !is_read {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: 0,
                elapsed_ms,
            });
        }

        if !is_read && rows.len() == 1 {
            if let Some(count_val) = rows[0]
                .get("Count")
                .or_else(|| rows[0].get("count"))
                .and_then(serde_json::Value::as_u64)
            {
                if rows[0].len() == 1 {
                    return Ok(RelationalExecutionOutcome::Affected {
                        rows_affected: count_val,
                        elapsed_ms,
                    });
                }
            }
        }

        let (schema, columns, handle) = if rows.is_empty() && is_read {
            let (meta_schema, meta_cols) = extract_columns_from_json_metadata(&raw)
                .or(self
                    .describe_zero_row_query_schema(sql, effective_ro, &req_cancel)
                    .await)
                .unwrap_or_else(|| (Arc::new(Schema::empty()), Vec::new()));
            let w = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&meta_schema))?;
            (meta_schema, meta_cols, w.finish()?)
        } else {
            let (schema, columns, full_batch) = duckdb_json_rows_to_arrow(&rows)?;
            let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
            let total = full_batch.num_rows();
            let mut offset = 0usize;
            while offset < total {
                let len = (total - offset).min(STREAM_BATCH_ROWS);
                writer.write_batch(&full_batch.slice(offset, len))?;
                offset += len;
            }
            let handle = writer.finish()?;
            (schema, columns, handle)
        };
        let _ = schema;

        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns,
            elapsed_ms,
        })
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let tok = self
            .active_cancels
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&request_id));
        if let Some(t) = tok {
            t.cancel();
        }
        Ok(())
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        let rows = self.query_rows("SHOW DATABASES", true, &ctx.cancel).await?;
        let mut dbs = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(name) = Self::json_row_str(&row, &["database_name", "name", "database"]) {
                dbs.push(name);
            }
        }
        Ok(dbs)
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let schema_filter = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!(" AND schema_name = '{}'", escape_sql_literal(s)))
            .unwrap_or_default();
        let sql = format!(
            "SELECT sql FROM duckdb_tables() WHERE table_name = '{}'{} LIMIT 1",
            escape_sql_literal(table),
            schema_filter
        );
        let rows = self.query_rows(&sql, true, &ctx.cancel).await?;
        rows.first()
            .and_then(|r| Self::json_row_str(r, &["sql", "SQL"]))
            .ok_or_else(|| {
                CairnError::not_found(format!("DuckDB DDL not found for table `{table}`"))
            })
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let clean = strip_leading_explain_prefix(sql);
        if (self.is_read_only() || ctx.read_only) && analyze {
            Self::enforce_read_only_sql(clean)?;
        }
        let explain_sql = explain_sql_template(SqlDialect::DuckDb, clean, analyze);
        let rows = self.query_rows(&explain_sql, false, &ctx.cancel).await?;
        let plan_text = rows
            .iter()
            .filter_map(|r| {
                Self::json_row_str(r, &["explain_value", "plan", "physical_plan", "value"])
            })
            .collect::<Vec<_>>()
            .join("\n");

        if let Ok(parsed) = parse_duckdb_explain_json(&plan_text, analyze) {
            return Ok(parsed);
        }
        Ok(parse_text_explain_plan(
            &plan_text,
            EngineId::DuckDb,
            SqlDialect::DuckDb,
            analyze,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_core::EnvironmentTag;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn duckdb_http_zero_row_select_preserves_columns_via_describe_and_metadata() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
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
                        let Ok(n) = sock.read(&mut tmp).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let sql = String::from_utf8_lossy(&buf[header_end..header_end + content_len])
                        .trim()
                        .to_string();

                    let body = if sql.contains("version()") {
                        r#"[{"version":"v1.1.3"}]"#.to_string()
                    } else if sql.starts_with("DESCRIBE ") {
                        serde_json::json!([
                            {"column_name": "id", "column_type": "INTEGER", "null": "NO"},
                            {"column_name": "name", "column_type": "VARCHAR", "null": "YES"},
                            {"column_name": "active", "column_type": "BOOLEAN", "null": "YES"},
                            {"column_name": "score", "column_type": "DOUBLE", "null": "YES"}
                        ])
                        .to_string()
                    } else if sql.contains("WITH_META_ENVELOPE") {
                        serde_json::json!({
                            "columns": [
                                {"name": "k", "type": "BIGINT", "nullable": false},
                                {"name": "v", "type": "VARCHAR", "nullable": true}
                            ],
                            "rows": []
                        })
                        .to_string()
                    } else {
                        "[]".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let spill = std::env::temp_dir().join(format!("cairn-duck-0row-http-{}", Uuid::new_v4()));
        let driver = DuckDbDriver::connect(DuckDbConnectOptions {
            endpoint_url: Some(format!("http://127.0.0.1:{port}")),
            read_only: true,
            spill_dir: Some(spill),
            ..DuckDbConnectOptions::default()
        })
        .await
        .unwrap();

        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        // 1. 0-row SELECT returning `[]` falls back to DESCRIBE and preserves all 4 columns + types
        let out = driver
            .execute_query(
                &ctx,
                "SELECT 1 AS id, 'a' AS name, true AS active, 1.5 AS score WHERE 1 = 0",
            )
            .await
            .unwrap();
        let RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } = out
        else {
            panic!("expected ResultSet");
        };
        assert_eq!(handle.total_rows, 0);
        assert_eq!(columns.len(), 4);
        assert_eq!(columns[0].name, "id");
        assert_eq!(columns[0].data_type, "INTEGER");
        assert!(!columns[0].nullable);
        assert_eq!(columns[1].name, "name");
        assert_eq!(columns[2].name, "active");
        assert_eq!(columns[3].name, "score");
        assert_eq!(handle.schema.fields().len(), 4);
        assert_eq!(handle.schema.field(0).data_type(), &DataType::Int64);
        assert_eq!(handle.schema.field(1).data_type(), &DataType::Utf8);
        assert_eq!(handle.schema.field(2).data_type(), &DataType::Boolean);
        assert_eq!(handle.schema.field(3).data_type(), &DataType::Float64);

        // 2. 0-row SELECT with inline JSON metadata envelope preserves columns directly
        let out2 = driver
            .execute_query(&ctx, "SELECT k, v FROM t WHERE 1 = 0 -- WITH_META_ENVELOPE")
            .await
            .unwrap();
        let RelationalExecutionOutcome::ResultSet {
            handle: h2,
            columns: c2,
            ..
        } = out2
        else {
            panic!("expected ResultSet");
        };
        assert_eq!(h2.total_rows, 0);
        assert_eq!(c2.len(), 2);
        assert_eq!(c2[0].name, "k");
        assert_eq!(c2[1].name, "v");
        assert_eq!(h2.schema.field(0).data_type(), &DataType::Int64);

        driver.disconnect().await.unwrap();
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn duckdb_local_cli_streaming_zero_row_select_preserves_columns() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("cairn-duck-0row-cli-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-duckdb.sh");
        let body = r#"#!/bin/sh
# Last argument is SQL passed after -c
for arg in "$@"; do sql="$arg"; done
case "$sql" in
  *"version()"*)
    printf '[{"version":"v1.1.3"}]\n'
    ;;
  "DESCRIBE "*)
    printf '[{"column_name":"user_id","column_type":"BIGINT","null":"NO"},{"column_name":"email","column_type":"VARCHAR","null":"YES"}]\n'
    ;;
  *)
    # 0-row SELECT emits empty stdout under -jsonlines
    :
    ;;
esac
"#;
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let driver = DuckDbDriver::connect(DuckDbConnectOptions {
            file_path: Some(":memory:".to_string()),
            cli_path: Some(script.to_string_lossy().into_owned()),
            read_only: true,
            spill_dir: Some(dir.join("spill")),
            ..DuckDbConnectOptions::default()
        })
        .await
        .unwrap();

        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
        let out = driver
            .execute_query(&ctx, "SELECT 1 AS user_id, 'a@b.c' AS email WHERE 1 = 0")
            .await
            .unwrap();
        let RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } = out
        else {
            panic!("expected ResultSet");
        };
        assert_eq!(handle.total_rows, 0);
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].name, "user_id");
        assert_eq!(columns[0].data_type, "BIGINT");
        assert_eq!(columns[1].name, "email");
        assert_eq!(columns[1].data_type, "VARCHAR");
        assert_eq!(handle.schema.fields().len(), 2);
        assert_eq!(handle.schema.field(0).data_type(), &DataType::Int64);
        assert_eq!(handle.schema.field(1).data_type(), &DataType::Utf8);

        driver.disconnect().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
