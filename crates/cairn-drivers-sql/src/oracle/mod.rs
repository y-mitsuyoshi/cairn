//! Pure-Rust Oracle Autonomous Database / 19c / 23ai driver over ORDS REST-Enabled SQL.
//!
//! Features:
//! - Zero Oracle Instant Client C dependencies; pure-Rust HTTPS via `cairn-core::HttpClient`
//!   (`rustls` + `ring`, zero OpenSSL).
//! - Sends SQL directly to `POST {base_url}/ords/{schema}/_/sql` (`Content-Type: application/sql`)
//!   with HTTP Basic or OAuth2 Bearer authentication.
//! - Enforces Air-Gap policy (`enforce_air_gap_policy`), plaintext HTTP credential leak guard,
//!   and `SqlDialect::Oracle` Read-Only statement guard.
//! - Parses ORDS JSON `items[].resultSet.{metadata, items}` into typed Arrow `RecordBatch`
//!   spilled to `0600` IPC files.
//! - Introspects `USER_TABLES`, `ALL_TAB_COLUMNS`, and `ALL_CONSTRAINTS` (PK & FK metadata),
//!   plus `EXPLAIN PLAN FOR ...` + `DBMS_XPLAN.DISPLAY()`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::secret::REDACTED_MARKER;
use cairn_core::{
    default_spill_dir, encode_basic_auth, enforce_air_gap_policy, explain_sql_template,
    parse_text_explain_plan, percent_encode_path_segment, split_statements, ArrowPageWriter,
    CairnError, CairnResult, ColumnMeta, ColumnSummary, DataSourceDriver, EngineId,
    ExecutionContext, ExplainPlanResult, ForeignKeyMeta, HealthStatus, HttpClient,
    HttpClientConfig, HttpRequest, HttpScheme, Paradigm, Redactor, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString, SqlDialect,
    StatementKind, TableMeta, DEFAULT_HTTP_IO_TIMEOUT,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::strip_leading_explain_prefix;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;

/// Authentication mode for Oracle ORDS REST-Enabled SQL.
#[derive(Clone)]
pub enum OracleAuth {
    /// HTTP Basic auth (ORDS database user / Autonomous Database ADMIN user).
    Basic {
        username: String,
        password: SecretString,
    },
    /// OAuth 2.0 Bearer access token issued by ORDS OAuth client or OCI IAM.
    BearerToken(SecretString),
}

impl fmt::Debug for OracleAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Basic { username, .. } => f
                .debug_struct("OracleAuth::Basic")
                .field("username", username)
                .field("password", &REDACTED_MARKER)
                .finish(),
            Self::BearerToken(_) => f
                .debug_tuple("OracleAuth::BearerToken")
                .field(&REDACTED_MARKER)
                .finish(),
        }
    }
}

/// Connection parameters for Oracle ORDS REST-Enabled SQL (`{base_url}/ords/{schema}/_/sql`).
#[derive(Clone)]
pub struct OracleConnectOptions {
    /// ORDS base URL (e.g. `"https://abc123.adb.us-ashburn-1.oraclecloudapps.com"`).
    pub base_url: String,
    /// ORDS REST-enabled schema alias (e.g. `"admin"` or `"hr"`).
    pub schema: String,
    pub auth: OracleAuth,
    pub read_only: bool,
    pub air_gapped: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
}

impl fmt::Debug for OracleConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OracleConnectOptions")
            .field("base_url", &self.base_url)
            .field("schema", &self.schema)
            .field("auth", &self.auth)
            .field("read_only", &self.read_only)
            .field("air_gapped", &self.air_gapped)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

fn validate_ords_schema(schema: &str) -> CairnResult<String> {
    let trimmed = schema.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains("..")
        || trimmed.bytes().any(|b| {
            b == b'/'
                || b == b'?'
                || b == b'#'
                || b == b'\\'
                || b.is_ascii_whitespace()
                || b.is_ascii_control()
        })
    {
        return Err(CairnError::invalid_input(
            "Oracle ORDS schema alias must be 1..=128 characters with no path or control characters",
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OracleArrowKind {
    Int64,
    Float64,
    Bool,
    Utf8,
}

impl OracleArrowKind {
    fn from_ords_col(col_type: &str, precision: Option<i64>, scale: Option<i64>) -> Self {
        match col_type.trim().to_ascii_uppercase().as_str() {
            "INTEGER" | "INT" | "SMALLINT" | "PLS_INTEGER" | "BINARY_INTEGER" => Self::Int64,
            "NUMBER" | "NUMERIC" | "DECIMAL" => {
                // Only exact fixed integers with known precision 1..=18 fit losslessly in Int64.
                // All fractional/scaled DECIMAL/NUMBER columns and wide (>18) or unspecified
                // precision values stay lossless Utf8 instead of lossy IEEE-754 Float64.
                match (precision, scale) {
                    (Some(p), Some(0)) if (1..=18).contains(&p) => Self::Int64,
                    _ => Self::Utf8,
                }
            }
            "FLOAT" | "BINARY_FLOAT" | "BINARY_DOUBLE" | "DOUBLE" | "REAL" => Self::Float64,
            "BOOLEAN" => Self::Bool,
            _ => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Bool => DataType::Boolean,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

struct OrdsColumnSpec {
    json_key: String,
    display_name: String,
    kind: OracleArrowKind,
}

fn parse_ords_schema(
    result_set: &serde_json::Value,
) -> (Arc<Schema>, Vec<ColumnSummary>, Vec<OrdsColumnSpec>) {
    let metadata = result_set
        .get("metadata")
        .and_then(serde_json::Value::as_array);
    let mut fields = Vec::new();
    let mut summaries = Vec::new();
    let mut specs = Vec::new();

    if let Some(cols) = metadata {
        for (idx, col) in cols.iter().enumerate() {
            let display_name = col
                .get("columnName")
                .or_else(|| col.get("name"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("COL_{idx}"));
            let json_key = col
                .get("jsonColumnName")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| display_name.to_ascii_lowercase());
            let raw_type = col
                .get("columnTypeName")
                .or_else(|| col.get("type"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("VARCHAR2");
            let precision = col.get("precision").and_then(serde_json::Value::as_i64);
            let scale = col.get("scale").and_then(serde_json::Value::as_i64);
            let nullable = col
                .get("isNullable")
                .map(|v| {
                    v.as_bool()
                        .unwrap_or_else(|| v.as_i64().map(|i| i != 0).unwrap_or(true))
                })
                .unwrap_or(true);
            let kind = OracleArrowKind::from_ords_col(raw_type, precision, scale);

            fields.push(Field::new(&display_name, kind.arrow_type(), true));
            summaries.push(ColumnSummary {
                name: display_name.clone(),
                data_type: raw_type.to_ascii_uppercase(),
                nullable,
            });
            specs.push(OrdsColumnSpec {
                json_key,
                display_name,
                kind,
            });
        }
    }

    (Arc::new(Schema::new(fields)), summaries, specs)
}

fn ords_cell<'a>(
    row: &'a serde_json::Value,
    spec: &OrdsColumnSpec,
) -> Option<&'a serde_json::Value> {
    let obj = row.as_object()?;
    obj.get(&spec.json_key)
        .or_else(|| obj.get(&spec.display_name))
        .or_else(|| {
            obj.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&spec.display_name))
                .map(|(_, v)| v)
        })
}

fn build_ords_batch(
    schema: &Arc<Schema>,
    specs: &[OrdsColumnSpec],
    rows: &[serde_json::Value],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(specs.len());

    for spec in specs {
        let array: ArrayRef = match spec.kind {
            OracleArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match ords_cell(row, spec) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_i64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "Oracle ORDS INT64 overflow for `{}`: {num}",
                                    spec.display_name
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "Oracle ORDS INT64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Oracle ORDS INT64 value for `{}`: {other}",
                                spec.display_name
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            OracleArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match ords_cell(row, spec) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_f64().ok_or_else(|| {
                                CairnError::protocol(format!(
                                    "Oracle ORDS FLOAT64 invalid for `{}`: {num}",
                                    spec.display_name
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<f64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "Oracle ORDS FLOAT64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Oracle ORDS FLOAT64 value for `{}`: {other}",
                                spec.display_name
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            OracleArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match ords_cell(row, spec) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(serde_json::Value::Number(num)) => {
                            b.append_value(num.as_i64().unwrap_or(0) != 0);
                        }
                        Some(serde_json::Value::String(s)) => {
                            let t = s.trim();
                            b.append_value(
                                t == "1"
                                    || t.eq_ignore_ascii_case("true")
                                    || t.eq_ignore_ascii_case("y"),
                            );
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Oracle ORDS BOOLEAN value for `{}`: {other}",
                                spec.display_name
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            OracleArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match ords_cell(row, spec) {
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

fn parse_ords_affected_rows(item: &serde_json::Value) -> u64 {
    if let Some(n) = item.get("rowsAffected").and_then(serde_json::Value::as_u64) {
        return n;
    }
    if let Some(lines) = item.get("response").and_then(serde_json::Value::as_array) {
        for line in lines {
            if let Some(s) = line.as_str() {
                if let Some(first_tok) = s.split_whitespace().next() {
                    if let Ok(count) = first_tok.parse::<u64>() {
                        return count;
                    }
                }
            }
        }
    }
    0
}

fn map_ords_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let detail = parsed
        .as_ref()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("cause"))
                .or_else(|| v.get("title"))
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or_else(|| body.trim());
    let safe = Redactor::redact(detail);
    match status {
        401 | 403 => CairnError::auth_failed(format!("Oracle ORDS HTTP {status}: {safe}")),
        404 => CairnError::not_found(format!("Oracle ORDS endpoint not found: {safe}")),
        _ => CairnError::protocol(format!("Oracle ORDS HTTP {status}: {safe}")),
    }
}

fn escape_oracle_str(val: &str) -> String {
    val.replace('\'', "''")
}

fn row_val_ci(row: &serde_json::Value, key: &str) -> Option<String> {
    let obj = row.as_object()?;
    let val = obj
        .get(&key.to_ascii_lowercase())
        .or_else(|| obj.get(key))
        .or_else(|| {
            obj.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })?;
    match val {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        serde_json::Value::String(_) => None,
        other => Some(other.to_string()),
    }
}

/// Pure-Rust Oracle ORDS REST-Enabled SQL driver.
pub struct OracleDriver {
    client: HttpClient,
    base_path: String,
    active_schema: RwLock<String>,
    auth: OracleAuth,
    active_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl OracleDriver {
    /// Connect to an Oracle ORDS REST-Enabled SQL endpoint (`{base_url}/ords/{schema}/_/sql`).
    pub async fn connect(opts: OracleConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();
        let schema = validate_ords_schema(&opts.schema)?;

        let raw_url = opts.base_url.trim();
        enforce_air_gap_policy(opts.air_gapped, raw_url)?;

        let (mut cfg, base_path) = HttpClientConfig::from_url(raw_url)?;
        if matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "Oracle ORDS credentials cannot be sent over plaintext HTTP to non-loopback hosts",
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
        let driver = Self {
            client,
            base_path,
            active_schema: RwLock::new(schema),
            auth: opts.auth,
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        };

        // Connectivity probe
        let cancel = CancellationToken::new();
        let _ = driver
            .execute_ords_raw("SELECT 1 AS OK FROM DUAL", &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_schema(&self) -> String {
        self.active_schema
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "admin".to_string())
    }

    fn ords_sql_path(&self) -> String {
        let schema = self.active_schema();
        let encoded = percent_encode_path_segment(&schema);
        let bp = self.base_path.trim_end_matches('/');
        if bp.ends_with("/ords") {
            format!("{bp}/{encoded}/_/sql")
        } else {
            format!("{bp}/ords/{encoded}/_/sql")
        }
    }

    fn auth_header_value(&self) -> CairnResult<String> {
        match &self.auth {
            OracleAuth::Basic { username, password } => {
                if username.trim().is_empty() {
                    return Err(CairnError::auth_failed(
                        "Oracle ORDS Basic auth requires a non-empty username",
                    ));
                }
                Ok(encode_basic_auth(username.trim(), password.expose()))
            }
            OracleAuth::BearerToken(tok) => {
                let raw = tok.expose().trim();
                if raw.is_empty() {
                    return Err(CairnError::auth_failed(
                        "Oracle ORDS Bearer token must not be empty",
                    ));
                }
                Ok(format!("Bearer {raw}"))
            }
        }
    }

    fn enforce_read_only_sql(sql: &str) -> CairnResult<()> {
        let stmts = split_statements(sql, SqlDialect::Oracle);
        for stmt in &stmts {
            if stmt.kind != StatementKind::Read {
                return Err(CairnError::read_only_violation(format!(
                    "Oracle ORDS read-only mode blocks {:?} statement (`{}`)",
                    stmt.kind,
                    stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                )));
            }
        }
        Ok(())
    }

    async fn execute_ords_raw(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<serde_json::Value> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let auth_val = self.auth_header_value()?;
        let path = self.ords_sql_path();
        let req = HttpRequest::post(path)
            .header("Content-Type", "application/sql")
            .header("Accept", "application/json")
            .header("Authorization", auth_val)
            .body(sql.as_bytes().to_vec());

        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            return Err(map_ords_http_error(resp.status, &text));
        }
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| CairnError::protocol(format!("invalid Oracle ORDS JSON response: {e}")))?;

        // Check statement-level ORDS errors (Oracle ORA-xxxxx errors often arrive inside HTTP 200 items[]).
        if let Some(items) = parsed.get("items").and_then(serde_json::Value::as_array) {
            for item in items {
                let err_code = item
                    .get("errorCode")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let err_details = item
                    .get("errorDetails")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                if err_code != 0 || err_details.is_some() {
                    let detail = err_details.unwrap_or("Oracle SQL execution error");
                    return Err(CairnError::protocol(format!(
                        "Oracle ORDS error (code {err_code}): {}",
                        Redactor::redact(detail)
                    )));
                }
            }
        }

        Ok(parsed)
    }

    async fn query_items_rows(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<serde_json::Value>> {
        let resp = self.execute_ords_raw(sql, cancel).await?;
        let rows = resp
            .get("items")
            .and_then(serde_json::Value::as_array)
            .and_then(|items| items.iter().rev().find(|it| it.get("resultSet").is_some()))
            .and_then(|it| it.get("resultSet"))
            .and_then(|rs| rs.get("items"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(rows)
    }
}

#[async_trait]
impl DataSourceDriver for OracleDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Oracle
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let version = match self
            .query_items_rows(
                "SELECT BANNER FROM V$VERSION FETCH FIRST 1 ROWS ONLY",
                &ctx.cancel,
            )
            .await
        {
            Ok(rows) => rows
                .first()
                .and_then(|r| row_val_ci(r, "BANNER"))
                .unwrap_or_else(|| "Oracle Database (ORDS)".to_string()),
            Err(_) => {
                let _ = self
                    .execute_ords_raw("SELECT 1 AS OK FROM DUAL", &ctx.cancel)
                    .await?;
                "Oracle Database (ORDS)".to_string()
            }
        };

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(version),
            detail: Some(if self.is_read_only() {
                format!("ORDS schema `{}`, read-only", self.active_schema())
            } else {
                format!("ORDS schema `{}`, read-write", self.active_schema())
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
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for OracleDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Oracle
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let tables_sql = "SELECT TABLE_NAME FROM USER_TABLES ORDER BY TABLE_NAME";
        let cols_sql = "SELECT OWNER, TABLE_NAME, COLUMN_NAME, DATA_TYPE, NULLABLE, DATA_DEFAULT \
                        FROM ALL_TAB_COLUMNS \
                        WHERE OWNER = USER \
                        ORDER BY TABLE_NAME, COLUMN_ID";
        let cons_sql = "SELECT c.TABLE_NAME, c.CONSTRAINT_NAME, c.CONSTRAINT_TYPE, \
                               cc.COLUMN_NAME, r.TABLE_NAME AS REF_TABLE, rcc.COLUMN_NAME AS REF_COLUMN \
                        FROM ALL_CONSTRAINTS c \
                        JOIN ALL_CONS_COLUMNS cc \
                          ON c.OWNER = cc.OWNER AND c.CONSTRAINT_NAME = cc.CONSTRAINT_NAME \
                        LEFT JOIN ALL_CONSTRAINTS r \
                          ON c.R_OWNER = r.OWNER AND c.R_CONSTRAINT_NAME = r.CONSTRAINT_NAME \
                        LEFT JOIN ALL_CONS_COLUMNS rcc \
                          ON r.OWNER = rcc.OWNER AND r.CONSTRAINT_NAME = rcc.CONSTRAINT_NAME \
                         AND cc.POSITION = rcc.POSITION \
                        WHERE c.OWNER = USER AND c.CONSTRAINT_TYPE IN ('P', 'R') \
                        ORDER BY c.TABLE_NAME, c.CONSTRAINT_NAME, cc.POSITION";

        let table_rows = self.query_items_rows(tables_sql, &ctx.cancel).await?;
        let col_rows = self.query_items_rows(cols_sql, &ctx.cancel).await?;
        let cons_rows = self
            .query_items_rows(cons_sql, &ctx.cancel)
            .await
            .unwrap_or_default();

        let mut pk_cols: HashSet<(String, String)> = HashSet::new();
        type FkAcc = BTreeMap<String, (String, Vec<String>, Vec<String>)>;
        let mut fk_by_table: HashMap<String, FkAcc> = HashMap::new();

        for r in &cons_rows {
            let (Some(tbl), Some(cname), Some(ctype), Some(col)) = (
                row_val_ci(r, "TABLE_NAME"),
                row_val_ci(r, "CONSTRAINT_NAME"),
                row_val_ci(r, "CONSTRAINT_TYPE"),
                row_val_ci(r, "COLUMN_NAME"),
            ) else {
                continue;
            };
            if ctype.eq_ignore_ascii_case("P") {
                pk_cols.insert((tbl, col));
            } else if ctype.eq_ignore_ascii_case("R") {
                if let Some(ref_tbl) = row_val_ci(r, "REF_TABLE") {
                    let ref_col = row_val_ci(r, "REF_COLUMN").unwrap_or_default();
                    let entry = fk_by_table
                        .entry(tbl)
                        .or_default()
                        .entry(cname)
                        .or_insert_with(|| (ref_tbl, Vec::new(), Vec::new()));
                    entry.1.push(col);
                    if !ref_col.is_empty() {
                        entry.2.push(ref_col);
                    }
                }
            }
        }

        let mut owner_name = self.active_schema().to_ascii_uppercase();
        let mut cols_by_table: HashMap<String, Vec<ColumnMeta>> = HashMap::new();
        for r in &col_rows {
            if let Some(owner) = row_val_ci(r, "OWNER") {
                owner_name = owner;
            }
            let (Some(tbl), Some(cname)) =
                (row_val_ci(r, "TABLE_NAME"), row_val_ci(r, "COLUMN_NAME"))
            else {
                continue;
            };
            let dtype = row_val_ci(r, "DATA_TYPE").unwrap_or_else(|| "VARCHAR2".to_string());
            let nullable = row_val_ci(r, "NULLABLE")
                .map(|s| !s.eq_ignore_ascii_case("N"))
                .unwrap_or(true);
            let default_expr = row_val_ci(r, "DATA_DEFAULT");
            let is_pk = pk_cols.contains(&(tbl.clone(), cname.clone()));
            cols_by_table.entry(tbl).or_default().push(ColumnMeta {
                name: cname,
                data_type: dtype,
                nullable,
                is_primary_key: is_pk,
                default_expr,
            });
        }

        let mut tables = Vec::with_capacity(table_rows.len());
        for r in &table_rows {
            let Some(tbl) = row_val_ci(r, "TABLE_NAME") else {
                continue;
            };
            let columns = cols_by_table.remove(&tbl).unwrap_or_default();
            let foreign_keys = fk_by_table
                .remove(&tbl)
                .map(|map| {
                    map.into_iter()
                        .map(|(name, (referenced_table, columns, referenced_columns))| {
                            ForeignKeyMeta {
                                name,
                                columns,
                                referenced_table,
                                referenced_columns,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            tables.push(TableMeta {
                name: tbl,
                kind: "table".to_string(),
                columns,
                indexes: Vec::new(),
                foreign_keys,
                parent_table: None,
            });
        }

        let namespaces = if tables.is_empty() {
            Vec::new()
        } else {
            vec![SchemaNamespace {
                name: owner_name,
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
        let resp_res = self.execute_ords_raw(sql, &req_cancel).await;

        if let Ok(mut guard) = self.active_cancels.lock() {
            guard.remove(&ctx.request_id);
        }

        let resp = resp_res?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let items = resp
            .get("items")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Find the last item carrying a resultSet (handles scripts with preamble statements).
        if let Some(rs_item) = items.iter().rev().find(|it| it.get("resultSet").is_some()) {
            if let Some(result_set) = rs_item.get("resultSet") {
                let (schema, columns, specs) = parse_ords_schema(result_set);
                let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
                if let Some(rows) = result_set
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                {
                    let mut offset = 0usize;
                    while offset < rows.len() {
                        let end = (offset + STREAM_BATCH_ROWS).min(rows.len());
                        let batch = build_ords_batch(&schema, &specs, &rows[offset..end])?;
                        writer.write_batch(&batch)?;
                        offset = end;
                    }
                }
                let handle = writer.finish()?;
                return Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                });
            }
        }

        let affected: u64 = items.iter().map(parse_ords_affected_rows).sum();
        Ok(RelationalExecutionOutcome::Affected {
            rows_affected: affected,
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
        let rows = self
            .query_items_rows(
                "SELECT USERNAME FROM ALL_USERS ORDER BY USERNAME",
                &ctx.cancel,
            )
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            if let Some(u) = row_val_ci(r, "USERNAME") {
                out.push(u);
            }
        }
        Ok(out)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let valid = validate_ords_schema(database)?;
        if let Ok(mut guard) = self.active_schema.write() {
            *guard = valid;
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let sql = match namespace.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ns) => format!(
                "SELECT DBMS_METADATA.GET_DDL('TABLE', '{}', '{}') AS DDL FROM DUAL",
                escape_oracle_str(&table.to_ascii_uppercase()),
                escape_oracle_str(&ns.to_ascii_uppercase()),
            ),
            None => format!(
                "SELECT DBMS_METADATA.GET_DDL('TABLE', '{}') AS DDL FROM DUAL",
                escape_oracle_str(&table.to_ascii_uppercase()),
            ),
        };
        let rows = self.query_items_rows(&sql, &ctx.cancel).await?;
        rows.first()
            .and_then(|r| row_val_ci(r, "DDL"))
            .ok_or_else(|| {
                CairnError::not_found(format!("Oracle DDL not found for table `{table}`"))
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
        let clean = strip_leading_explain_prefix(sql)
            .trim()
            .trim_end_matches(';')
            .trim();
        if self.is_read_only() || ctx.read_only {
            Self::enforce_read_only_sql(clean)?;
        }
        let stmts = split_statements(clean, SqlDialect::Oracle);
        if stmts.len() != 1 {
            return Err(CairnError::invalid_input(
                "Oracle EXPLAIN PLAN requires a single SQL statement",
            ));
        }
        let explain_stmt = explain_sql_template(SqlDialect::Oracle, clean, analyze);
        let batch_sql =
            format!("{explain_stmt};\nSELECT PLAN_TABLE_OUTPUT FROM TABLE(DBMS_XPLAN.DISPLAY());");
        let rows = self.query_items_rows(&batch_sql, &ctx.cancel).await?;
        let plan_text = rows
            .iter()
            .filter_map(|r| row_val_ci(r, "PLAN_TABLE_OUTPUT"))
            .collect::<Vec<_>>()
            .join("\n");

        Ok(parse_text_explain_plan(
            &plan_text,
            EngineId::Oracle,
            SqlDialect::Oracle,
            analyze,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::StringArray;
    use cairn_core::EnvironmentTag;

    #[test]
    fn oracle_decimal_and_number_preserve_exact_string_precision() {
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMBER", Some(10), Some(0)),
            OracleArrowKind::Int64
        );
        // Any fractional scale, DECIMAL/NUMERIC, or wide/unspecified precision -> lossless Utf8
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMBER", Some(10), Some(2)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("DECIMAL", Some(12), Some(4)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMERIC", Some(8), Some(2)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMBER", Some(38), Some(0)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMBER", Some(0), Some(0)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("NUMBER", None, Some(0)),
            OracleArrowKind::Utf8
        );
        assert_eq!(
            OracleArrowKind::from_ords_col("BINARY_DOUBLE", None, None),
            OracleArrowKind::Float64
        );

        let rs = serde_json::json!({
            "metadata": [
                {"columnName": "PRICE", "jsonColumnName": "price", "columnTypeName": "DECIMAL", "precision": 10, "scale": 2},
                {"columnName": "BIG_DEC", "jsonColumnName": "big_dec", "columnTypeName": "NUMBER", "precision": 38, "scale": 8}
            ],
            "items": [
                {"price": "19.90", "big_dec": "12345678901234567890.12345678"}
            ]
        });
        let (schema, _cols, specs) = parse_ords_schema(&rs);
        let batch = build_ords_batch(&schema, &specs, rs["items"].as_array().unwrap()).unwrap();
        assert_eq!(schema.field(0).data_type(), &DataType::Utf8);
        assert_eq!(schema.field(1).data_type(), &DataType::Utf8);
        assert_eq!(
            batch
                .column(0)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(0),
            "19.90"
        );
        assert_eq!(
            batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(0),
            "12345678901234567890.12345678"
        );
    }

    #[tokio::test]
    async fn oracle_explain_structured_enforces_read_only_and_single_statement() {
        let (cfg, base_path) = HttpClientConfig::from_url("http://127.0.0.1:1").unwrap();
        let driver = OracleDriver {
            client: HttpClient::new(cfg).unwrap(),
            base_path,
            active_schema: std::sync::RwLock::new("hr".to_string()),
            auth: OracleAuth::Basic {
                username: "hr".to_string(),
                password: SecretString::new("pw"),
            },
            read_only: Arc::new(AtomicBool::new(true)),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: std::env::temp_dir(),
        };

        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
        for blocked in [
            "DELETE FROM EMPLOYEES",
            "UPDATE EMPLOYEES SET SALARY = 0",
            "DROP TABLE EMPLOYEES",
            "SELECT 1 FROM DUAL; DROP TABLE EMPLOYEES",
        ] {
            let err = driver
                .explain_structured(&ctx, blocked, false)
                .await
                .unwrap_err();
            assert!(
                matches!(err, CairnError::ReadOnlyViolation(_)),
                "expected ReadOnlyViolation for `{blocked}`, got: {err}"
            );
        }

        // Even in read-write mode, multi-statement EXPLAIN injection is rejected
        driver.set_read_only(false).await.unwrap();
        let rw_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
        let err = driver
            .explain_structured(&rw_ctx, "SELECT 1 FROM DUAL; SELECT 2 FROM DUAL", false)
            .await
            .unwrap_err();
        assert!(matches!(err, CairnError::InvalidInput(_)), "got: {err}");
    }
}
