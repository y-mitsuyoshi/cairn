//! Pure-Rust Google BigQuery REST v2 driver built on `cairn-core::http_client`.
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`) against `https://bigquery.googleapis.com` or custom
//!   local BigQuery emulator endpoints (`endpoint_url`).
//! - Refuses transmitting OAuth2 Bearer tokens over plaintext `http://` to non-loopback hosts.
//! - True server-side Read-Only preflight via `dryRun: true` asserting `statementType == "SELECT"`
//!   before executing real BigQuery jobs.
//! - Configurable `maximumBytesBilled` cost guardrail (default 10 GiB).
//! - Paginated `pageToken` (`maxResults = 4096`) streaming directly into `0600` Arrow IPC spill files.
//! - Native job cancellation via `POST .../jobs/{jobId}/cancel`.
//! - Bounded-concurrency (`buffer_unordered(8)`) dataset/table introspection, zero-cost `dryRun`
//!   EXPLAIN + `statistics.query.queryPlan[]` EXPLAIN ANALYZE, running jobs monitor, and `TableInfoSummary`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use cairn_core::{
    default_spill_dir, now_epoch_ms, parse_text_explain_plan, percent_encode_path_segment,
    percent_encode_query_component, ArrowPageWriter, CairnError, CairnResult, ColumnMeta,
    ColumnSummary, ConnectionConfig, CredentialProvider, DataSourceDriver, EngineId,
    ExecutionContext, ExplainPlanNode, ExplainPlanResult, HealthStatus, HttpClient,
    HttpClientConfig, HttpRequest, HttpScheme, Paradigm, Redactor, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString, ServerMetricItem,
    ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, TableInfoSummary, TableMeta,
    DEFAULT_HTTP_IO_TIMEOUT,
};
use futures_util::stream::{self, StreamExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cloud_iam::{resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions};
use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const BQ_MAX_RESULTS_PAGE: u32 = 4_096;
const DEFAULT_MAX_BYTES_BILLED: u64 = 10 * 1024 * 1024 * 1024; // 10 GiB cost guardrail
const INTROSPECT_CONCURRENCY: usize = 8;

/// Connection parameters for Google BigQuery REST v2 (or local emulator).
#[derive(Clone)]
pub struct BigQueryConnectOptions {
    pub project_id: String,
    pub dataset: Option<String>,
    pub location: Option<String>,
    /// OAuth2 Bearer access token (`CloudCredential`).
    pub access_token: Option<SecretString>,
    /// Optional custom endpoint URL (defaults to `https://bigquery.googleapis.com`).
    pub endpoint_url: Option<String>,
    /// Cost-safety byte cap per query job (`maximumBytesBilled`, defaults to 10 GiB).
    pub maximum_bytes_billed: Option<u64>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
}

impl fmt::Debug for BigQueryConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BigQueryConnectOptions")
            .field("project_id", &self.project_id)
            .field("dataset", &self.dataset)
            .field("location", &self.location)
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("endpoint_url", &self.endpoint_url)
            .field("maximum_bytes_billed", &self.maximum_bytes_billed)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

impl BigQueryConnectOptions {
    /// Resolve a GCP ADC / Service Account OAuth2 Bearer token via Cloud IAM and inject it into
    /// `self.access_token`.
    pub async fn apply_cloud_iam(
        &mut self,
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        cancel: &CancellationToken,
    ) -> CairnResult<bool> {
        if let Some(resolved) = resolve_sql_cloud_iam_secret(config, creds, runtime, cancel).await?
        {
            self.access_token = Some(resolved.secret);
            return Ok(true);
        }
        Ok(false)
    }
}

fn validate_bq_project_id(project_id: &str) -> CairnResult<()> {
    if project_id.is_empty()
        || project_id.len() > 128
        || project_id.contains("..")
        || !project_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(CairnError::invalid_input(
            "BigQuery project_id must be 1..=128 characters matching [A-Za-z0-9._-]",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BqArrowKind {
    Int64,
    Float64,
    Bool,
    Binary,
    Utf8,
}

impl BqArrowKind {
    fn from_bq_field(field_type: &str, mode: &str) -> Self {
        if mode.eq_ignore_ascii_case("REPEATED") {
            return Self::Utf8;
        }
        match field_type.trim().to_ascii_uppercase().as_str() {
            "INT64" | "INTEGER" => Self::Int64,
            "FLOAT64" | "FLOAT" => Self::Float64,
            "BOOL" | "BOOLEAN" => Self::Bool,
            "BYTES" => Self::Binary,
            _ => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Bool => DataType::Boolean,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

#[derive(Debug, Clone)]
struct BqFieldSchema {
    name: String,
    field_type: String,
    repeated: bool,
    subfields: Vec<BqFieldSchema>,
}

impl BqFieldSchema {
    fn from_json(item: &serde_json::Value, idx: usize) -> Self {
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("col_{idx}"));
        let field_type = item
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("STRING")
            .to_string();
        let mode = item
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("NULLABLE");
        let repeated = mode.eq_ignore_ascii_case("REPEATED");
        let subfields = item
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .map(|(i, sub)| Self::from_json(sub, i))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            name,
            field_type,
            repeated,
            subfields,
        }
    }

    fn is_record(&self) -> bool {
        let u = self.field_type.to_ascii_uppercase();
        u == "RECORD" || u == "STRUCT"
    }
}

fn decode_bq_nested_json(val: &serde_json::Value, field: &BqFieldSchema) -> serde_json::Value {
    if val.is_null() {
        return serde_json::Value::Null;
    }
    if field.repeated {
        let single = BqFieldSchema {
            name: field.name.clone(),
            field_type: field.field_type.clone(),
            repeated: false,
            subfields: field.subfields.clone(),
        };
        if let Some(arr) = val.as_array() {
            let items: Vec<serde_json::Value> = arr
                .iter()
                .map(|entry| {
                    let inner = entry.get("v").unwrap_or(entry);
                    decode_bq_nested_json(inner, &single)
                })
                .collect();
            return serde_json::Value::Array(items);
        }
    }
    if field.is_record() {
        if let Some(cells) = val.get("f").and_then(serde_json::Value::as_array) {
            let mut map = serde_json::Map::new();
            for (idx, cell) in cells.iter().enumerate() {
                let inner = cell.get("v").unwrap_or(&serde_json::Value::Null);
                if let Some(sub) = field.subfields.get(idx) {
                    map.insert(sub.name.clone(), decode_bq_nested_json(inner, sub));
                } else {
                    map.insert(format!("f_{idx}"), inner.clone());
                }
            }
            return serde_json::Value::Object(map);
        }
    }
    match field.field_type.to_ascii_uppercase().as_str() {
        "BOOL" | "BOOLEAN" => match val {
            serde_json::Value::Bool(b) => serde_json::Value::Bool(*b),
            serde_json::Value::String(s) => serde_json::Value::Bool(s.eq_ignore_ascii_case("true")),
            other => other.clone(),
        },
        _ => val.clone(),
    }
}

fn parse_bq_schema(
    schema_obj: &serde_json::Value,
) -> (
    Arc<Schema>,
    Vec<ColumnSummary>,
    Vec<BqArrowKind>,
    Vec<BqFieldSchema>,
) {
    let raw_fields = schema_obj
        .get("fields")
        .and_then(serde_json::Value::as_array);
    let mut fields = Vec::new();
    let mut summaries = Vec::new();
    let mut kinds = Vec::new();
    let mut field_schemas = Vec::new();

    if let Some(list) = raw_fields {
        for (idx, item) in list.iter().enumerate() {
            let fs = BqFieldSchema::from_json(item, idx);
            let mode = item
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("NULLABLE");
            let kind = BqArrowKind::from_bq_field(&fs.field_type, mode);
            let nullable = !mode.eq_ignore_ascii_case("REQUIRED");
            let display_type = if fs.repeated {
                format!("ARRAY<{}>", fs.field_type)
            } else {
                fs.field_type.clone()
            };
            fields.push(Field::new(&fs.name, kind.arrow_type(), true));
            summaries.push(ColumnSummary {
                name: fs.name.clone(),
                data_type: display_type,
                nullable,
            });
            kinds.push(kind);
            field_schemas.push(fs);
        }
    }

    let schema = Arc::new(Schema::new(fields));
    (schema, summaries, kinds, field_schemas)
}

fn bq_cell_at(row: &serde_json::Value, col_idx: usize) -> Option<&serde_json::Value> {
    row.get("f")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.get(col_idx))
        .and_then(|c| c.get("v"))
}

fn build_bq_batch(
    schema: &Arc<Schema>,
    kinds: &[BqArrowKind],
    field_schemas: &[BqFieldSchema],
    rows: &[serde_json::Value],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            BqArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match bq_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "BigQuery INT64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_i64().ok_or_else(|| {
                                CairnError::protocol(format!("BigQuery INT64 overflow: {num}"))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected BigQuery INT64 value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            BqArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match bq_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => match s.trim() {
                            "NaN" => b.append_value(f64::NAN),
                            "Infinity" => b.append_value(f64::INFINITY),
                            "-Infinity" => b.append_value(f64::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f64>().map_err(|e| {
                                    CairnError::protocol(format!(
                                        "BigQuery FLOAT64 parse failed `{other}`: {e}"
                                    ))
                                })?;
                                b.append_value(v);
                            }
                        },
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_f64().ok_or_else(|| {
                                CairnError::protocol(format!("BigQuery FLOAT64 invalid: {num}"))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected BigQuery FLOAT64 value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            BqArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match bq_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(serde_json::Value::String(s)) => {
                            b.append_value(s.eq_ignore_ascii_case("true"));
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected BigQuery BOOL value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            BqArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match bq_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let bytes = BASE64_STANDARD.decode(s).map_err(|e| {
                                CairnError::protocol(format!(
                                    "invalid BigQuery BYTES base64 payload: {e}"
                                ))
                            })?;
                            b.append_value(bytes);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected BigQuery BYTES value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            BqArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                let fschema = field_schemas.get(col_idx);
                for row in rows {
                    match bq_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(val) if fschema.is_some_and(|fs| fs.repeated || fs.is_record()) => {
                            if let Some(fs) = fschema {
                                b.append_value(decode_bq_nested_json(val, fs).to_string());
                            } else {
                                b.append_value(val.to_string());
                            }
                        }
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

fn map_bq_http_error(status: u16, body: &str) -> CairnError {
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.trim().to_string());
    match status {
        401 | 403 => CairnError::auth_failed(format!("BigQuery HTTP {status}: {detail}")),
        404 => CairnError::not_found(format!("BigQuery resource not found: {detail}")),
        _ => CairnError::protocol(format!("BigQuery HTTP {status}: {detail}")),
    }
}

type ActiveJobsMap = Arc<Mutex<HashMap<Uuid, (String, Option<String>)>>>;

/// Pure-Rust Google BigQuery REST v2 driver.
pub struct BigQueryDriver {
    client: HttpClient,
    base_path: String,
    project_id: String,
    location: Option<String>,
    access_token: Option<SecretString>,
    maximum_bytes_billed: u64,
    active_dataset: RwLock<Option<String>>,
    active_jobs: ActiveJobsMap,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl BigQueryDriver {
    /// Connect to Google BigQuery REST v2 (or local BigQuery emulator).
    pub async fn connect(opts: BigQueryConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();
        validate_bq_project_id(&opts.project_id)?;

        let raw_endpoint = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://bigquery.googleapis.com");
        let (mut cfg, base_path) = HttpClientConfig::from_url(raw_endpoint)?;

        // Security guardrail (#136): refuse transmitting OAuth2 Bearer tokens over plaintext
        // HTTP to non-loopback hosts.
        let has_token = opts
            .access_token
            .as_ref()
            .is_some_and(|t| !t.expose().trim().is_empty());
        if has_token && matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "BigQuery OAuth2 access tokens cannot be sent over plaintext HTTP to non-loopback hosts",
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
            project_id: opts.project_id,
            location: opts
                .location
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty()),
            access_token: opts.access_token,
            maximum_bytes_billed: opts
                .maximum_bytes_billed
                .unwrap_or(DEFAULT_MAX_BYTES_BILLED),
            active_dataset: RwLock::new(
                opts.dataset
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty()),
            ),
            active_jobs: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        };

        // Verify connectivity via lightweight dataset listing (maxResults=1)
        let cancel = CancellationToken::new();
        let probe_path = format!(
            "/bigquery/v2/projects/{}/datasets?maxResults=1",
            percent_encode_path_segment(&driver.project_id)
        );
        let _ = driver.rest_json("GET", &probe_path, None, &cancel).await?;

        Ok(driver)
    }

    /// Resolve GCP ADC / Service Account OAuth2 token via Cloud IAM into `opts` and connect to BigQuery.
    pub async fn connect_with_cloud_iam(
        mut opts: BigQueryConnectOptions,
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        cancel: &CancellationToken,
    ) -> CairnResult<Self> {
        let _ = opts.apply_cloud_iam(config, creds, runtime, cancel).await?;
        Self::connect(opts).await
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_dataset(&self) -> Option<String> {
        self.active_dataset.read().ok().and_then(|g| g.clone())
    }

    fn set_active_dataset(&self, ds: Option<String>) {
        if let Ok(mut g) = self.active_dataset.write() {
            *g = ds.filter(|s| !s.trim().is_empty());
        }
    }

    async fn rest_json(
        &self,
        method: &str,
        sub_path: &str,
        body: Option<&serde_json::Value>,
        cancel: &CancellationToken,
    ) -> CairnResult<serde_json::Value> {
        let full_path = format!("{}{}", self.base_path, sub_path);
        let mut req = HttpRequest::new(method, full_path).header("Accept", "application/json");
        if matches!(self.client.config().scheme, HttpScheme::Https) {
            if let Some(tok) = self
                .access_token
                .as_ref()
                .map(SecretString::expose)
                .filter(|t| !t.trim().is_empty())
            {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
        }
        if let Some(val) = body {
            req = req.json_body(serde_json::to_string(val)?);
        }

        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            return Err(map_bq_http_error(resp.status, &text));
        }
        if text.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(&text)
            .map_err(|e| CairnError::protocol(format!("invalid BigQuery REST JSON response: {e}")))
    }

    fn build_query_job_body(&self, sql: &str, dry_run: bool) -> serde_json::Value {
        let mut query_obj = serde_json::Map::new();
        query_obj.insert(
            "query".to_string(),
            serde_json::Value::String(sql.to_string()),
        );
        query_obj.insert("useLegacySql".to_string(), serde_json::Value::Bool(false));
        query_obj.insert(
            "maximumBytesBilled".to_string(),
            serde_json::Value::String(self.maximum_bytes_billed.to_string()),
        );
        if let Some(ds) = self.active_dataset() {
            query_obj.insert(
                "defaultDataset".to_string(),
                serde_json::json!({
                    "projectId": self.project_id,
                    "datasetId": ds,
                }),
            );
        }
        let mut config = serde_json::Map::new();
        config.insert("query".to_string(), serde_json::Value::Object(query_obj));
        if dry_run {
            config.insert("dryRun".to_string(), serde_json::Value::Bool(true));
        }
        let mut root = serde_json::Map::new();
        root.insert(
            "configuration".to_string(),
            serde_json::Value::Object(config),
        );
        if let Some(ref loc) = self.location {
            root.insert(
                "jobReference".to_string(),
                serde_json::json!({
                    "projectId": self.project_id,
                    "location": loc,
                }),
            );
        }
        serde_json::Value::Object(root)
    }

    async fn cancel_job_on_server(
        client: HttpClient,
        base_path: String,
        project_id: String,
        access_token: Option<SecretString>,
        job_id: String,
        location: Option<String>,
    ) -> CairnResult<()> {
        let mut sub_path = format!(
            "/bigquery/v2/projects/{}/jobs/{}/cancel",
            percent_encode_path_segment(&project_id),
            percent_encode_path_segment(&job_id)
        );
        if let Some(loc) = location.filter(|l| !l.trim().is_empty()) {
            let _ = write!(
                &mut sub_path,
                "?location={}",
                percent_encode_query_component(&loc)
            );
        }
        let full_path = format!("{base_path}{sub_path}");
        let mut req = HttpRequest::post(full_path).header("Accept", "application/json");
        if matches!(client.config().scheme, HttpScheme::Https) {
            if let Some(tok) = access_token
                .as_ref()
                .map(SecretString::expose)
                .filter(|t| !t.trim().is_empty())
            {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
        }
        let cancel = CancellationToken::new();
        let resp = tokio::time::timeout(Duration::from_secs(5), client.send(&req, &cancel))
            .await
            .map_err(|_| CairnError::timeout("BigQuery job cancel RPC timed out after 5s"))??;
        if !resp.is_success() {
            return Err(map_bq_http_error(resp.status, &resp.body_string_lossy()));
        }
        Ok(())
    }

    async fn fetch_table_resource(
        &self,
        dataset: &str,
        table: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<serde_json::Value> {
        let path = format!(
            "/bigquery/v2/projects/{}/datasets/{}/tables/{}",
            percent_encode_path_segment(&self.project_id),
            percent_encode_path_segment(dataset),
            percent_encode_path_segment(table)
        );
        self.rest_json("GET", &path, None, cancel).await
    }
}

#[async_trait]
impl DataSourceDriver for BigQueryDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::BigQuery
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let path = format!(
            "/bigquery/v2/projects/{}/datasets?maxResults=1",
            percent_encode_path_segment(&self.project_id)
        );
        let _ = self.rest_json("GET", &path, None, &ctx.cancel).await?;
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("Google BigQuery ({})", self.project_id)),
            detail: Some(if self.is_read_only() {
                "read-only (dryRun preflight)".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let jobs: Vec<(String, Option<String>)> = self
            .active_jobs
            .lock()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for (job_id, loc) in jobs {
            let _ = Self::cancel_job_on_server(
                self.client.clone(),
                self.base_path.clone(),
                self.project_id.clone(),
                self.access_token.clone(),
                job_id,
                loc,
            )
            .await;
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for BigQueryDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::BigQuery
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let datasets = match self.active_dataset() {
            Some(ds) => vec![ds],
            None => self.list_databases(ctx).await?,
        };

        let mut namespaces = Vec::with_capacity(datasets.len());
        for ds in datasets {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut table_ids: Vec<String> = Vec::new();
            let mut next_token: Option<String> = None;
            for _ in 0..200 {
                let mut list_path = format!(
                    "/bigquery/v2/projects/{}/datasets/{}/tables?maxResults=500",
                    percent_encode_path_segment(&self.project_id),
                    percent_encode_path_segment(&ds)
                );
                if let Some(ref pt) = next_token {
                    let _ = write!(
                        &mut list_path,
                        "&pageToken={}",
                        percent_encode_query_component(pt)
                    );
                }
                let list_val = self.rest_json("GET", &list_path, None, &ctx.cancel).await?;
                if let Some(arr) = list_val.get("tables").and_then(serde_json::Value::as_array) {
                    for t in arr {
                        if let Some(tid) = t
                            .get("tableReference")
                            .and_then(|r| r.get("tableId"))
                            .and_then(serde_json::Value::as_str)
                        {
                            table_ids.push(tid.to_string());
                        }
                    }
                }
                let next = list_val
                    .get("nextPageToken")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if next.is_none() || next == next_token {
                    break;
                }
                next_token = next;
            }

            let ds_ref = ds.clone();
            let cancel_ref = ctx.cancel.clone();
            let mut tables: Vec<TableMeta> = stream::iter(table_ids)
                .map(|tid| {
                    let ds_name = ds_ref.clone();
                    let cancel_tok = cancel_ref.clone();
                    async move {
                        let detail = self
                            .fetch_table_resource(&ds_name, &tid, &cancel_tok)
                            .await
                            .ok()?;
                        let raw_type = detail
                            .get("type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("TABLE");
                        let kind = match raw_type.to_ascii_uppercase().as_str() {
                            "VIEW" => "view",
                            "MATERIALIZED_VIEW" => "materialized_view",
                            "EXTERNAL" => "foreign_table",
                            _ => "table",
                        }
                        .to_string();

                        let columns: Vec<ColumnMeta> = detail
                            .get("schema")
                            .and_then(|s| s.get("fields"))
                            .and_then(serde_json::Value::as_array)
                            .map(|fields| {
                                fields
                                    .iter()
                                    .filter_map(|f| {
                                        let cname = f
                                            .get("name")
                                            .and_then(serde_json::Value::as_str)?
                                            .to_string();
                                        let ftype = f
                                            .get("type")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("STRING");
                                        let mode = f
                                            .get("mode")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("NULLABLE");
                                        let data_type = if mode.eq_ignore_ascii_case("REPEATED") {
                                            format!("ARRAY<{ftype}>")
                                        } else {
                                            ftype.to_string()
                                        };
                                        Some(ColumnMeta {
                                            name: cname,
                                            data_type,
                                            nullable: !mode.eq_ignore_ascii_case("REQUIRED"),
                                            is_primary_key: false,
                                            default_expr: f
                                                .get("defaultValueExpression")
                                                .and_then(serde_json::Value::as_str)
                                                .map(str::to_string),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();

                        Some(TableMeta {
                            name: tid,
                            kind,
                            columns,
                            indexes: Vec::new(),
                            foreign_keys: Vec::new(),
                            parent_table: None,
                        })
                    }
                })
                .buffer_unordered(INTROSPECT_CONCURRENCY)
                .filter_map(|opt| async move { opt })
                .collect()
                .await;

            tables.sort_by(|a, b| a.name.cmp(&b.name));
            namespaces.push(SchemaNamespace { name: ds, tables });
        }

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

        let jobs_path = format!(
            "/bigquery/v2/projects/{}/jobs",
            percent_encode_path_segment(&self.project_id)
        );

        // True server-side Read-Only preflight using BigQuery `dryRun: true`.
        if self.is_read_only() || ctx.read_only {
            let dry_body = self.build_query_job_body(sql, true);
            let dry_resp = self
                .rest_json("POST", &jobs_path, Some(&dry_body), &ctx.cancel)
                .await?;
            let stmt_type = dry_resp
                .get("statistics")
                .and_then(|s| s.get("query"))
                .and_then(|q| q.get("statementType"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !stmt_type.eq_ignore_ascii_case("SELECT") {
                return Err(CairnError::read_only_violation(format!(
                    "BigQuery Read-Only mode blocked statementType `{stmt_type}` during dryRun preflight"
                )));
            }
        }

        let started = Instant::now();
        let job_body = self.build_query_job_body(sql, false);
        let job_resp = self
            .rest_json("POST", &jobs_path, Some(&job_body), &ctx.cancel)
            .await?;

        if let Some(err_msg) = job_resp
            .get("status")
            .and_then(|s| s.get("errorResult"))
            .and_then(|e| e.get("message"))
            .and_then(serde_json::Value::as_str)
        {
            return Err(CairnError::protocol(format!(
                "BigQuery job failed: {err_msg}"
            )));
        }

        let job_id = job_resp
            .get("jobReference")
            .and_then(|r| r.get("jobId"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                CairnError::protocol("BigQuery jobs.insert response missing `jobReference.jobId`")
            })?;
        let job_loc = job_resp
            .get("jobReference")
            .and_then(|r| r.get("location"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| self.location.clone());

        if let Ok(mut map) = self.active_jobs.lock() {
            map.insert(ctx.request_id, (job_id.clone(), job_loc.clone()));
        }

        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_watch = ctx.cancel.clone();
        let c_client = self.client.clone();
        let c_base = self.base_path.clone();
        let c_proj = self.project_id.clone();
        let c_tok = self.access_token.clone();
        let c_jid = job_id.clone();
        let c_loc = job_loc.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_watch.cancelled() => {
                    let _ = Self::cancel_job_on_server(c_client, c_base, c_proj, c_tok, c_jid, c_loc).await;
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let exec_res = async {
            let mut page_token: Option<String> = None;
            let mut writer_opt: Option<ArrowPageWriter> = None;
            let mut schema_opt: Option<Arc<Schema>> = None;
            let mut summaries: Vec<ColumnSummary> = Vec::new();
            let mut kinds: Vec<BqArrowKind> = Vec::new();
            let mut field_schemas: Vec<BqFieldSchema> = Vec::new();
            let mut is_result_set = false;
            let mut rows_affected = 0u64;
            let max_wait = Duration::from_secs(300);

            loop {
                if ctx.cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                if started.elapsed() > max_wait {
                    return Err(CairnError::timeout(format!(
                        "BigQuery query job `{job_id}` exceeded {}s wait limit",
                        max_wait.as_secs()
                    )));
                }
                let mut res_path = format!(
                    "/bigquery/v2/projects/{}/queries/{}?maxResults={BQ_MAX_RESULTS_PAGE}&timeoutMs=10000",
                    percent_encode_path_segment(&self.project_id),
                    percent_encode_path_segment(&job_id)
                );
                if let Some(ref loc) = job_loc {
                    let _ = write!(
                        &mut res_path,
                        "&location={}",
                        percent_encode_query_component(loc)
                    );
                }
                if let Some(ref pt) = page_token {
                    let _ = write!(
                        &mut res_path,
                        "&pageToken={}",
                        percent_encode_query_component(pt)
                    );
                }

                let page_val = self.rest_json("GET", &res_path, None, &ctx.cancel).await?;
                if let Some(errs) = page_val.get("errors").and_then(serde_json::Value::as_array) {
                    if let Some(first_err) = errs.first() {
                        let msg = first_err
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("BigQuery query job returned errors");
                        return Err(CairnError::protocol(format!("BigQuery query error: {msg}")));
                    }
                }
                let complete = page_val
                    .get("jobComplete")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                if !complete {
                    tokio::select! {
                        () = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                        () = tokio::time::sleep(Duration::from_millis(250)) => {}
                    }
                    continue;
                }

                if let Some(dml) = page_val.get("numDmlAffectedRows").and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                }) {
                    rows_affected = dml;
                }

                if schema_opt.is_none() {
                    if let Some(schema_obj) = page_val.get("schema") {
                        let (schema, cols, bq_kinds, bq_fields) = parse_bq_schema(schema_obj);
                        if !cols.is_empty() {
                            is_result_set = true;
                            let writer =
                                ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
                            schema_opt = Some(schema);
                            summaries = cols;
                            kinds = bq_kinds;
                            field_schemas = bq_fields;
                            writer_opt = Some(writer);
                        }
                    }
                }

                if let (Some(rows_arr), Some(schema), Some(writer)) = (
                    page_val.get("rows").and_then(serde_json::Value::as_array),
                    &schema_opt,
                    writer_opt.as_mut(),
                ) {
                    if !rows_arr.is_empty() {
                        let batch = build_bq_batch(schema, &kinds, &field_schemas, rows_arr)?;
                        writer.write_batch(&batch)?;
                    }
                }

                let next_token = page_val
                    .get("pageToken")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if next_token.is_some() && next_token == page_token {
                    return Err(CairnError::protocol(
                        "BigQuery getQueryResults repeated identical pageToken",
                    ));
                }
                page_token = next_token;
                if page_token.is_none() {
                    break;
                }
            }

            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if is_result_set {
                let writer = writer_opt.ok_or_else(|| {
                    CairnError::internal("BigQuery Arrow writer missing for result set")
                })?;
                let handle = writer.finish()?;
                Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns: summaries,
                    elapsed_ms,
                })
            } else {
                Ok(RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                })
            }
        }
        .await;

        watcher_done.cancel();
        let _ = watcher.await;
        if let Ok(mut map) = self.active_jobs.lock() {
            map.remove(&ctx.request_id);
        }
        exec_res
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let entry = self
            .active_jobs
            .lock()
            .ok()
            .and_then(|g| g.get(&request_id).cloned());
        if let Some((job_id, loc)) = entry {
            let _ = Self::cancel_job_on_server(
                self.client.clone(),
                self.base_path.clone(),
                self.project_id.clone(),
                self.access_token.clone(),
                job_id,
                loc,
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
        let ds = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_dataset())
            .ok_or_else(|| {
                CairnError::invalid_input("BigQuery get_table_ddl requires a dataset namespace")
            })?;
        let detail = self.fetch_table_resource(&ds, table, &ctx.cancel).await?;
        if let Some(view_sql) = detail
            .get("view")
            .and_then(|v| v.get("query"))
            .and_then(serde_json::Value::as_str)
        {
            return Ok(format!(
                "CREATE VIEW `{}.{}.{}` AS\n{view_sql};",
                self.project_id, ds, table
            ));
        }

        let mut col_lines = Vec::new();
        if let Some(fields) = detail
            .get("schema")
            .and_then(|s| s.get("fields"))
            .and_then(serde_json::Value::as_array)
        {
            for f in fields {
                let name = f
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("col");
                let ftype = f
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("STRING");
                let mode = f
                    .get("mode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("NULLABLE");
                let mut line = if mode.eq_ignore_ascii_case("REPEATED") {
                    format!("    `{name}` ARRAY<{ftype}>")
                } else {
                    format!("    `{name}` {ftype}")
                };
                if mode.eq_ignore_ascii_case("REQUIRED") {
                    line.push_str(" NOT NULL");
                }
                col_lines.push(line);
            }
        }
        Ok(format!(
            "CREATE TABLE `{}.{}.{}` (\n{}\n);",
            self.project_id,
            ds,
            table,
            col_lines.join(",\n")
        ))
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut dbs: Vec<String> = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..200 {
            let mut path = format!(
                "/bigquery/v2/projects/{}/datasets?maxResults=500",
                percent_encode_path_segment(&self.project_id)
            );
            if let Some(ref pt) = next_token {
                let _ = write!(
                    &mut path,
                    "&pageToken={}",
                    percent_encode_query_component(pt)
                );
            }
            let val = self.rest_json("GET", &path, None, &ctx.cancel).await?;
            if let Some(arr) = val.get("datasets").and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(id) = item
                        .get("datasetReference")
                        .and_then(|r| r.get("datasetId"))
                        .and_then(serde_json::Value::as_str)
                    {
                        dbs.push(id.to_string());
                    }
                }
            }
            let next = val
                .get("nextPageToken")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if next.is_none() || next == next_token {
                break;
            }
            next_token = next;
        }
        dbs.sort();
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "BigQuery dataset name cannot be empty",
            ));
        }
        self.set_active_dataset(Some(trimmed.to_string()));
        Ok(())
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let path = format!(
            "/bigquery/v2/projects/{}/jobs?stateFilter=RUNNING&projection=FULL&allUsers=true&maxResults=100",
            percent_encode_path_segment(&self.project_id)
        );
        let val = self.rest_json("GET", &path, None, &ctx.cancel).await?;
        let mut out = Vec::new();
        if let Some(jobs) = val.get("jobs").and_then(serde_json::Value::as_array) {
            for j in jobs {
                let id = j
                    .get("jobReference")
                    .and_then(|r| r.get("jobId"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let user = j
                    .get("user_email")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let state = j
                    .get("status")
                    .and_then(|s| s.get("state"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let info = j
                    .get("configuration")
                    .and_then(|c| c.get("query"))
                    .and_then(|q| q.get("query"))
                    .and_then(serde_json::Value::as_str)
                    .map(Redactor::redact);
                out.push(ServerProcessEntry {
                    id,
                    user,
                    host: None,
                    database: self.active_dataset(),
                    command: Some("QUERY".to_string()),
                    state,
                    duration_ms: None,
                    info,
                });
            }
        }
        Ok(out)
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "BigQuery job cancellation is blocked in read-only mode",
            ));
        }
        let jid = process_id.trim();
        if jid.is_empty() {
            return Err(CairnError::invalid_input("BigQuery job id cannot be empty"));
        }
        Self::cancel_job_on_server(
            self.client.clone(),
            self.base_path.clone(),
            self.project_id.clone(),
            self.access_token.clone(),
            jid.to_string(),
            self.location.clone(),
        )
        .await?;
        Ok(true)
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let datasets = self.list_databases(ctx).await.unwrap_or_default();
        let running = self.list_processes(ctx).await.unwrap_or_default();
        Ok(ServerMetricsSnapshot {
            engine: EngineId::BigQuery,
            summary: format!(
                "BigQuery `{}` ({} datasets, {} running jobs)",
                self.project_id,
                datasets.len(),
                running.len()
            ),
            metrics: vec![
                ServerMetricItem {
                    key: "datasets".to_string(),
                    label: "Datasets".to_string(),
                    value: datasets.len().to_string(),
                    unit: None,
                    category: "storage".to_string(),
                },
                ServerMetricItem {
                    key: "running_jobs".to_string(),
                    label: "Running Jobs".to_string(),
                    value: running.len().to_string(),
                    unit: None,
                    category: "throughput".to_string(),
                },
                ServerMetricItem {
                    key: "max_bytes_billed_gb".to_string(),
                    label: "Cost Guardrail (Max Bytes Billed)".to_string(),
                    value: format!(
                        "{:.2}",
                        self.maximum_bytes_billed as f64 / (1024.0 * 1024.0 * 1024.0)
                    ),
                    unit: Some("GiB".to_string()),
                    category: "safety".to_string(),
                },
            ],
            collected_at_ms: now_epoch_ms(),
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
        let cleaned = crate::strip_leading_explain_prefix(sql);
        let jobs_path = format!(
            "/bigquery/v2/projects/{}/jobs",
            percent_encode_path_segment(&self.project_id)
        );

        if !analyze {
            let dry_body = self.build_query_job_body(cleaned, true);
            let resp = self
                .rest_json("POST", &jobs_path, Some(&dry_body), &ctx.cancel)
                .await?;
            let bytes = resp
                .get("statistics")
                .and_then(|s| s.get("totalBytesProcessed"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("0");
            let stmt_type = resp
                .get("statistics")
                .and_then(|s| s.get("query"))
                .and_then(|q| q.get("statementType"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("UNKNOWN");
            let summary = format!(
                "BigQuery Dry-Run Estimate (statementType={stmt_type})\n  Total Bytes Processed: {bytes} bytes"
            );
            return Ok(parse_text_explain_plan(
                &summary,
                EngineId::BigQuery,
                SqlDialect::BigQuery,
                false,
            ));
        }

        // Analyze executes query (still respecting dryRun RO gate!) and reads `queryPlan[]`.
        if self.is_read_only() || ctx.read_only {
            let dry_body = self.build_query_job_body(cleaned, true);
            let dry_resp = self
                .rest_json("POST", &jobs_path, Some(&dry_body), &ctx.cancel)
                .await?;
            let stmt_type = dry_resp
                .get("statistics")
                .and_then(|s| s.get("query"))
                .and_then(|q| q.get("statementType"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !stmt_type.eq_ignore_ascii_case("SELECT") {
                return Err(CairnError::read_only_violation(
                    "BigQuery EXPLAIN ANALYZE on non-SELECT SQL is blocked in read-only mode",
                ));
            }
        }

        let job_body = self.build_query_job_body(cleaned, false);
        let mut job_resp = self
            .rest_json("POST", &jobs_path, Some(&job_body), &ctx.cancel)
            .await?;

        let has_plan_already = job_resp
            .get("statistics")
            .and_then(|s| s.get("query"))
            .and_then(|q| q.get("queryPlan"))
            .and_then(serde_json::Value::as_array)
            .is_some();

        if !has_plan_already {
            let job_id = job_resp
                .get("jobReference")
                .and_then(|r| r.get("jobId"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let job_loc = job_resp
                .get("jobReference")
                .and_then(|r| r.get("location"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| self.location.clone());
            if let Some(jid) = job_id {
                let poll_started = Instant::now();
                let max_wait = Duration::from_secs(300);
                loop {
                    let state = job_resp
                        .get("status")
                        .and_then(|s| s.get("state"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    if state.eq_ignore_ascii_case("DONE") {
                        break;
                    }
                    if ctx.cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if poll_started.elapsed() > max_wait {
                        return Err(CairnError::timeout(format!(
                            "BigQuery EXPLAIN ANALYZE job `{jid}` timed out after {}s",
                            max_wait.as_secs()
                        )));
                    }
                    tokio::select! {
                        () = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                        () = tokio::time::sleep(Duration::from_millis(250)) => {}
                    }
                    let mut get_path = format!(
                        "/bigquery/v2/projects/{}/jobs/{}",
                        percent_encode_path_segment(&self.project_id),
                        percent_encode_path_segment(&jid)
                    );
                    if let Some(ref loc) = job_loc {
                        let _ = write!(
                            &mut get_path,
                            "?location={}",
                            percent_encode_query_component(loc)
                        );
                    }
                    job_resp = self.rest_json("GET", &get_path, None, &ctx.cancel).await?;
                }
            }
        }

        if let Some(err_msg) = job_resp
            .get("status")
            .and_then(|s| s.get("errorResult"))
            .and_then(|e| e.get("message"))
            .and_then(serde_json::Value::as_str)
        {
            return Err(CairnError::protocol(format!(
                "BigQuery EXPLAIN ANALYZE job failed: {err_msg}"
            )));
        }

        let stages = job_resp
            .get("statistics")
            .and_then(|s| s.get("query"))
            .and_then(|q| q.get("queryPlan"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut root_nodes = Vec::with_capacity(stages.len());
        for (idx, stage) in stages.iter().enumerate() {
            let name = stage
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Stage")
                .to_string();
            let actual_rows = stage
                .get("recordsWritten")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse::<f64>().ok());
            let compute_ms = stage
                .get("computeMsAvg")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse::<f64>().ok());
            let mut extra = BTreeMap::new();
            if let Some(st) = stage.get("status").and_then(serde_json::Value::as_str) {
                extra.insert("status".to_string(), st.to_string());
            }
            if let Some(rr) = stage.get("recordsRead").and_then(serde_json::Value::as_str) {
                extra.insert("records_read".to_string(), rr.to_string());
            }
            root_nodes.push(ExplainPlanNode {
                id: format!("bq-stage-{idx}"),
                node_type: name,
                relation: None,
                index_name: None,
                filter: None,
                startup_cost: None,
                total_cost: None,
                plan_rows: None,
                actual_rows,
                actual_time_ms: compute_ms,
                loops: None,
                buffers_shared_hit: None,
                buffers_shared_read: None,
                warnings: Vec::new(),
                children: Vec::new(),
                extra,
            });
        }

        Ok(ExplainPlanResult {
            engine: EngineId::BigQuery,
            dialect: SqlDialect::BigQuery,
            analyzed: true,
            planning_time_ms: None,
            execution_time_ms: None,
            root_nodes,
            warnings: Vec::new(),
            raw_plan: serde_json::to_string_pretty(&job_resp).unwrap_or_default(),
        })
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
        let ds = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_dataset())
            .ok_or_else(|| {
                CairnError::invalid_input("BigQuery get_table_info requires a dataset namespace")
            })?;
        let detail = self.fetch_table_resource(&ds, table, &ctx.cancel).await?;
        let raw_type = detail
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("TABLE");
        let table_type = match raw_type.to_ascii_uppercase().as_str() {
            "VIEW" => "view",
            "MATERIALIZED_VIEW" => "materialized_view",
            _ => "table",
        }
        .to_string();
        let exact_row_count = detail.get("numRows").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let num_bytes = detail.get("numBytes").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let comment = detail
            .get("description")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        let ddl = self.get_table_ddl(ctx, Some(&ds), table).await.ok();

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: Some(ds),
            table_type,
            exact_row_count,
            data_size_bytes: num_bytes,
            index_size_bytes: None,
            total_size_bytes: num_bytes,
            engine_name: Some("Google BigQuery".to_string()),
            collation: None,
            comment,
            parent_table: None,
            ddl,
        })
    }
}
