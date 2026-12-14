//! Pure-Rust AWS Athena JSON-RPC 1.1 driver signed with AWS Signature Version 4 (`rustls` + `ring`).
//!
//! Features:
//! - Pure-Rust SigV4 signing (`cairn_core::sign_aws_sigv4`, service `"athena"`) with zero OpenSSL.
//! - Resolves credentials from `AwsCredentials` directly or via `cloud_iam::resolve_aws_credentials`
//!   (OS Keychain, `~/.aws/credentials`, AWS IAM Identity Center SSO, and STS `AssumeRole`).
//! - Full async query lifecycle: `StartQueryExecution` -> `GetQueryExecution` polling ->
//!   paginated `GetQueryResults` (`NextToken`) streaming into `0600` Arrow IPC spill files.
//! - True server-side cancellation via `StopQueryExecution` on `CancellationToken` / `cancel_query`.
//! - Zero-scan-cost metadata introspection via `ListDatabases` and `ListTableMetadata`.
//! - Enforces Air-Gap policy (`enforce_air_gap_policy`) and `SqlDialect::Athena` Read-Only guard.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, enforce_air_gap_policy, explain_sql_template, format_amz_date_now,
    parse_text_explain_plan, sign_aws_sigv4, split_statements, ArrowPageWriter, AwsCredentials,
    AwsSigV4Params, CairnError, CairnResult, ColumnMeta, ColumnSummary, ConnectionConfig,
    CredentialProvider, DataSourceDriver, EngineId, ExecutionContext, ExplainPlanResult,
    HealthStatus, HttpClient, HttpClientConfig, HttpRequest, HttpScheme, Paradigm, Redactor,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SqlDialect,
    StatementKind, TableMeta, DEFAULT_HTTP_IO_TIMEOUT,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cloud_iam::{resolve_aws_credentials, CloudIamRuntimeOptions};
use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::strip_leading_explain_prefix;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const ATHENA_CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const ATHENA_MAX_RESULTS_PAGE: u32 = 1_000;
const CANCEL_RPC_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_ATHENA_CATALOG: &str = "AwsDataCatalog";

/// Connection parameters for AWS Athena JSON-RPC 1.1 API.
#[derive(Clone)]
pub struct AthenaConnectOptions {
    pub region: String,
    pub credentials: AwsCredentials,
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub workgroup: Option<String>,
    /// Optional S3 output location (e.g. `"s3://my-athena-results/prefix/"`).
    pub output_location: Option<String>,
    /// Optional endpoint URL override (defaults to `https://athena.{region}.amazonaws.com`).
    pub endpoint_url: Option<String>,
    pub read_only: bool,
    pub air_gapped: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
    /// Initial poll interval for `GetQueryExecution` (defaults to 150ms).
    pub poll_interval: Option<Duration>,
}

impl fmt::Debug for AthenaConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AthenaConnectOptions")
            .field("region", &self.region)
            .field("credentials", &self.credentials)
            .field("catalog", &self.catalog)
            .field("database", &self.database)
            .field("workgroup", &self.workgroup)
            .field("output_location", &self.output_location)
            .field("endpoint_url", &self.endpoint_url)
            .field("read_only", &self.read_only)
            .field("air_gapped", &self.air_gapped)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

fn validate_aws_region(region: &str) -> CairnResult<String> {
    let trimmed = region.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(CairnError::invalid_input(
            "AWS Athena region must be 1..=64 ASCII alphanumeric/hyphen characters",
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AthenaArrowKind {
    Int64,
    Float64,
    Bool,
    Utf8,
}

impl AthenaArrowKind {
    fn from_athena_type(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tinyint" | "smallint" | "int" | "integer" | "bigint" => Self::Int64,
            "float" | "double" | "real" => Self::Float64,
            "boolean" => Self::Bool,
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

fn parse_athena_schema(
    meta: &serde_json::Value,
) -> (Arc<Schema>, Vec<ColumnSummary>, Vec<AthenaArrowKind>) {
    let col_info = meta.get("ColumnInfo").and_then(serde_json::Value::as_array);
    let mut fields = Vec::new();
    let mut summaries = Vec::new();
    let mut kinds = Vec::new();

    if let Some(cols) = col_info {
        for (idx, col) in cols.iter().enumerate() {
            let name = col
                .get("Name")
                .or_else(|| col.get("Label"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("col_{idx}"));
            let raw_type = col
                .get("Type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("varchar");
            let nullable = col
                .get("Nullable")
                .and_then(serde_json::Value::as_str)
                .map(|s| !s.eq_ignore_ascii_case("NOT_NULL"))
                .unwrap_or(true);
            let kind = AthenaArrowKind::from_athena_type(raw_type);

            fields.push(Field::new(&name, kind.arrow_type(), true));
            summaries.push(ColumnSummary {
                name,
                data_type: raw_type.to_ascii_uppercase(),
                nullable,
            });
            kinds.push(kind);
        }
    }

    (Arc::new(Schema::new(fields)), summaries, kinds)
}

fn athena_cell_str(row: &serde_json::Value, col_idx: usize) -> Option<&str> {
    row.get("Data")
        .and_then(serde_json::Value::as_array)
        .and_then(|cells| cells.get(col_idx))
        .and_then(|cell| cell.get("VarCharValue"))
        .and_then(serde_json::Value::as_str)
}

fn row_is_header_row(row: &serde_json::Value, columns: &[ColumnSummary]) -> bool {
    if columns.is_empty() {
        return false;
    }
    let Some(cells) = row.get("Data").and_then(serde_json::Value::as_array) else {
        return false;
    };
    if cells.len() != columns.len() {
        return false;
    }
    columns.iter().enumerate().all(|(idx, col)| {
        cells
            .get(idx)
            .and_then(|c| c.get("VarCharValue"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|v| v == col.name)
    })
}

fn build_athena_batch(
    schema: &Arc<Schema>,
    kinds: &[AthenaArrowKind],
    rows: &[serde_json::Value],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            AthenaArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match athena_cell_str(row, col_idx) {
                        None => b.append_null(),
                        Some(s) => {
                            let v = s.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "Athena INT64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                    }
                }
                Arc::new(b.finish())
            }
            AthenaArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match athena_cell_str(row, col_idx) {
                        None => b.append_null(),
                        Some(s) => match s.trim() {
                            "NaN" | "nan" => b.append_value(f64::NAN),
                            "Infinity" | "inf" => b.append_value(f64::INFINITY),
                            "-Infinity" | "-inf" => b.append_value(f64::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f64>().map_err(|e| {
                                    CairnError::protocol(format!(
                                        "Athena FLOAT64 parse failed `{other}`: {e}"
                                    ))
                                })?;
                                b.append_value(v);
                            }
                        },
                    }
                }
                Arc::new(b.finish())
            }
            AthenaArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match athena_cell_str(row, col_idx) {
                        None => b.append_null(),
                        Some(s) => {
                            let t = s.trim();
                            b.append_value(t == "1" || t.eq_ignore_ascii_case("true"));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            AthenaArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match athena_cell_str(row, col_idx) {
                        None => b.append_null(),
                        Some(s) => b.append_value(s),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn map_athena_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let err_type = parsed
        .as_ref()
        .and_then(|v| v.get("__type").and_then(serde_json::Value::as_str))
        .unwrap_or("");
    let msg = parsed
        .as_ref()
        .and_then(|v| {
            v.get("Message")
                .or_else(|| v.get("message"))
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or_else(|| body.trim());
    let safe_msg = Redactor::redact(msg);

    if status == 401
        || status == 403
        || err_type.contains("UnrecognizedClientException")
        || err_type.contains("InvalidSignatureException")
        || err_type.contains("ExpiredTokenException")
        || err_type.contains("AccessDeniedException")
    {
        return CairnError::auth_failed(format!(
            "AWS Athena HTTP {status} ({err_type}): {safe_msg}"
        ));
    }
    if err_type.contains("ResourceNotFoundException") || status == 404 {
        return CairnError::not_found(format!("AWS Athena resource not found: {safe_msg}"));
    }
    if err_type.is_empty() {
        CairnError::protocol(format!("AWS Athena HTTP {status}: {safe_msg}"))
    } else {
        CairnError::protocol(format!("AWS Athena {err_type}: {safe_msg}"))
    }
}

fn quote_athena_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// Pure-Rust AWS Athena JSON-RPC 1.1 driver signed with SigV4.
pub struct AthenaDriver {
    client: HttpClient,
    base_path: String,
    region: String,
    credentials: AwsCredentials,
    catalog: String,
    active_database: RwLock<Option<String>>,
    workgroup: Option<String>,
    output_location: Option<String>,
    active_executions: Arc<Mutex<HashMap<Uuid, String>>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    poll_interval: Duration,
}

impl AthenaDriver {
    /// Connect to AWS Athena JSON-RPC 1.1 endpoint (or local mock endpoint).
    pub async fn connect(opts: AthenaConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();
        let region = validate_aws_region(&opts.region)?;

        if opts.credentials.access_key_id.trim().is_empty()
            || opts.credentials.secret_access_key.is_empty()
        {
            return Err(CairnError::auth_failed(
                "AWS Athena requires non-empty AWS access_key_id and secret_access_key",
            ));
        }

        let raw_endpoint = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://athena.{region}.amazonaws.com"));
        enforce_air_gap_policy(opts.air_gapped, &raw_endpoint)?;

        let (mut cfg, base_path) = HttpClientConfig::from_url(&raw_endpoint)?;
        if matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "AWS Athena SigV4 requests cannot be sent over plaintext HTTP to non-loopback hosts",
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
            region,
            credentials: opts.credentials,
            catalog: opts
                .catalog
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| DEFAULT_ATHENA_CATALOG.to_string()),
            active_database: RwLock::new(
                opts.database
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty()),
            ),
            workgroup: opts
                .workgroup
                .map(|w| w.trim().to_string())
                .filter(|w| !w.is_empty()),
            output_location: opts
                .output_location
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty()),
            active_executions: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
            poll_interval: opts
                .poll_interval
                .filter(|d| !d.is_zero())
                .unwrap_or(Duration::from_millis(150)),
        };

        // Connectivity & auth probe via ListDatabases (MaxResults = 1)
        let cancel = CancellationToken::new();
        let _ = driver
            .athena_rpc(
                "ListDatabases",
                &serde_json::json!({
                    "CatalogName": driver.catalog,
                    "MaxResults": 1,
                }),
                &cancel,
            )
            .await?;

        Ok(driver)
    }

    /// Resolve AWS credentials (Keychain / `~/.aws/credentials` / SSO / STS AssumeRole) from
    /// `config` + `CredentialProvider` and connect to AWS Athena.
    pub async fn connect_with_cloud_iam(
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        tls: TlsConfig,
        spill_dir: Option<PathBuf>,
        endpoint_override: Option<String>,
        cancel: &CancellationToken,
    ) -> CairnResult<Self> {
        let aws_creds = resolve_aws_credentials(config, creds, runtime, cancel).await?;
        let cloud_auth = config.cloud_auth.as_ref();
        let region = cloud_auth
            .and_then(|c| c.aws_region.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "us-east-1".to_string());
        Self::connect(AthenaConnectOptions {
            region,
            credentials: aws_creds,
            catalog: cloud_auth.and_then(|c| c.athena_catalog.clone()),
            database: config.database.clone(),
            workgroup: cloud_auth.and_then(|c| c.athena_workgroup.clone()),
            output_location: cloud_auth.and_then(|c| c.athena_output_location.clone()),
            endpoint_url: endpoint_override.or_else(|| {
                config
                    .host
                    .as_deref()
                    .filter(|h| h.starts_with("http://") || h.starts_with("https://"))
                    .map(str::to_string)
            }),
            read_only: config.read_only,
            air_gapped: runtime.air_gapped,
            tls,
            spill_dir,
            connect_timeout: None,
            io_timeout: None,
            poll_interval: None,
        })
        .await
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_database(&self) -> Option<String> {
        self.active_database.read().ok().and_then(|g| g.clone())
    }

    fn req_path(&self) -> String {
        if self.base_path.is_empty() {
            "/".to_string()
        } else {
            self.base_path.clone()
        }
    }

    async fn athena_rpc(
        &self,
        action: &str,
        body: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> CairnResult<serde_json::Value> {
        let payload = serde_json::to_vec(body)?;
        let path = self.req_path();
        let host_header = self.client.config().host_header_value();
        let target = format!("AmazonAthena.{action}");
        let amz_date = format_amz_date_now();
        let extra_headers = [
            ("content-type", ATHENA_CONTENT_TYPE),
            ("x-amz-target", target.as_str()),
        ];

        let sig_headers = sign_aws_sigv4(&AwsSigV4Params {
            method: "POST",
            host: &host_header,
            path: &path,
            query: "",
            region: &self.region,
            service: "athena",
            access_key_id: &self.credentials.access_key_id,
            secret_access_key: &self.credentials.secret_access_key,
            session_token: self.credentials.session_token.as_ref(),
            amz_date: &amz_date,
            extra_headers: &extra_headers,
            payload: &payload,
            include_payload_sha256_header: true,
        })?;

        let req = HttpRequest::post(path)
            .header("Content-Type", ATHENA_CONTENT_TYPE)
            .header("X-Amz-Target", target)
            .headers(sig_headers)
            .body(payload);

        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            return Err(map_athena_http_error(resp.status, &text));
        }
        if text.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(&text)
            .map_err(|e| CairnError::protocol(format!("invalid AWS Athena JSON response: {e}")))
    }

    async fn stop_execution_on_server(
        client: HttpClient,
        base_path: String,
        region: String,
        credentials: AwsCredentials,
        execution_id: String,
    ) -> CairnResult<()> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "QueryExecutionId": execution_id,
        }))?;
        let path = if base_path.is_empty() {
            "/".to_string()
        } else {
            base_path
        };
        let host_header = client.config().host_header_value();
        let target = "AmazonAthena.StopQueryExecution";
        let amz_date = format_amz_date_now();
        let extra_headers = [
            ("content-type", ATHENA_CONTENT_TYPE),
            ("x-amz-target", target),
        ];

        let sig_headers = sign_aws_sigv4(&AwsSigV4Params {
            method: "POST",
            host: &host_header,
            path: &path,
            query: "",
            region: &region,
            service: "athena",
            access_key_id: &credentials.access_key_id,
            secret_access_key: &credentials.secret_access_key,
            session_token: credentials.session_token.as_ref(),
            amz_date: &amz_date,
            extra_headers: &extra_headers,
            payload: &payload,
            include_payload_sha256_header: true,
        })?;

        let req = HttpRequest::post(path)
            .header("Content-Type", ATHENA_CONTENT_TYPE)
            .header("X-Amz-Target", target)
            .headers(sig_headers)
            .body(payload);

        let cancel = CancellationToken::new();
        let resp = tokio::time::timeout(CANCEL_RPC_TIMEOUT, client.send(&req, &cancel))
            .await
            .map_err(|_| {
                CairnError::timeout("AWS Athena StopQueryExecution timed out after 5s")
            })??;
        if !resp.is_success() {
            return Err(map_athena_http_error(
                resp.status,
                &resp.body_string_lossy(),
            ));
        }
        Ok(())
    }

    fn enforce_read_only_sql(sql: &str) -> CairnResult<()> {
        let stmts = split_statements(sql, SqlDialect::Athena);
        for stmt in &stmts {
            if stmt.kind != StatementKind::Read {
                return Err(CairnError::read_only_violation(format!(
                    "AWS Athena read-only mode blocks {:?} statement (`{}`)",
                    stmt.kind,
                    stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                )));
            }
        }
        Ok(())
    }

    async fn start_and_wait_execution(
        &self,
        sql: &str,
        request_id: Uuid,
        cancel: &CancellationToken,
    ) -> CairnResult<String> {
        let mut req_obj = serde_json::Map::new();
        req_obj.insert(
            "QueryString".to_string(),
            serde_json::Value::String(sql.to_string()),
        );
        req_obj.insert(
            "ClientRequestToken".to_string(),
            serde_json::Value::String(format!("cairn-athena-{}", request_id.simple())),
        );
        let mut qctx = serde_json::Map::new();
        qctx.insert(
            "Catalog".to_string(),
            serde_json::Value::String(self.catalog.clone()),
        );
        if let Some(db) = self.active_database() {
            qctx.insert("Database".to_string(), serde_json::Value::String(db));
        }
        req_obj.insert(
            "QueryExecutionContext".to_string(),
            serde_json::Value::Object(qctx),
        );
        if let Some(ref wg) = self.workgroup {
            req_obj.insert(
                "WorkGroup".to_string(),
                serde_json::Value::String(wg.clone()),
            );
        }
        if let Some(ref loc) = self.output_location {
            req_obj.insert(
                "ResultConfiguration".to_string(),
                serde_json::json!({ "OutputLocation": loc }),
            );
        }

        let start_resp = self
            .athena_rpc(
                "StartQueryExecution",
                &serde_json::Value::Object(req_obj),
                cancel,
            )
            .await?;

        let exec_id = start_resp
            .get("QueryExecutionId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CairnError::protocol("Athena StartQueryExecution missing `QueryExecutionId`")
            })?
            .to_string();

        if let Ok(mut guard) = self.active_executions.lock() {
            guard.insert(request_id, exec_id.clone());
        }

        let mut delay = self.poll_interval;
        loop {
            let poll_res = self
                .athena_rpc(
                    "GetQueryExecution",
                    &serde_json::json!({ "QueryExecutionId": exec_id }),
                    cancel,
                )
                .await;

            let poll_val = match poll_res {
                Ok(v) => v,
                Err(CairnError::Cancelled) => {
                    let _ = Self::stop_execution_on_server(
                        self.client.clone(),
                        self.base_path.clone(),
                        self.region.clone(),
                        self.credentials.clone(),
                        exec_id.clone(),
                    )
                    .await;
                    if let Ok(mut guard) = self.active_executions.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(CairnError::Cancelled);
                }
                Err(err) => {
                    if let Ok(mut guard) = self.active_executions.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(err);
                }
            };

            let status_obj = poll_val.get("QueryExecution").and_then(|q| q.get("Status"));
            let state = status_obj
                .and_then(|s| s.get("State"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("RUNNING");

            match state {
                "SUCCEEDED" => {
                    if let Ok(mut guard) = self.active_executions.lock() {
                        guard.remove(&request_id);
                    }
                    return Ok(exec_id);
                }
                "CANCELLED" => {
                    if let Ok(mut guard) = self.active_executions.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(CairnError::Cancelled);
                }
                "FAILED" => {
                    if let Ok(mut guard) = self.active_executions.lock() {
                        guard.remove(&request_id);
                    }
                    let reason = status_obj
                        .and_then(|s| s.get("StateChangeReason"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Athena query execution failed");
                    return Err(CairnError::protocol(format!(
                        "AWS Athena query failed: {}",
                        Redactor::redact(reason)
                    )));
                }
                _ => {
                    tokio::select! {
                        () = cancel.cancelled() => {
                            let _ = Self::stop_execution_on_server(
                                self.client.clone(),
                                self.base_path.clone(),
                                self.region.clone(),
                                self.credentials.clone(),
                                exec_id.clone(),
                            )
                            .await;
                            if let Ok(mut guard) = self.active_executions.lock() {
                                guard.remove(&request_id);
                            }
                            return Err(CairnError::Cancelled);
                        }
                        () = tokio::time::sleep(delay) => {}
                    }
                    delay = (delay * 2).min(Duration::from_millis(1000));
                }
            }
        }
    }

    async fn fetch_text_lines(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<String>> {
        let exec_id = self
            .start_and_wait_execution(sql, Uuid::new_v4(), cancel)
            .await?;
        let resp = self
            .athena_rpc(
                "GetQueryResults",
                &serde_json::json!({
                    "QueryExecutionId": exec_id,
                    "MaxResults": ATHENA_MAX_RESULTS_PAGE,
                }),
                cancel,
            )
            .await?;
        let mut lines = Vec::new();
        if let Some(rows) = resp
            .get("ResultSet")
            .and_then(|rs| rs.get("Rows"))
            .and_then(serde_json::Value::as_array)
        {
            for r in rows {
                if let Some(val) = athena_cell_str(r, 0) {
                    lines.push(val.to_string());
                }
            }
        }
        Ok(lines)
    }
}

#[async_trait]
impl DataSourceDriver for AthenaDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Athena
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let _ = self
            .athena_rpc(
                "ListDatabases",
                &serde_json::json!({
                    "CatalogName": self.catalog,
                    "MaxResults": 1,
                }),
                &ctx.cancel,
            )
            .await?;
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("AWS Athena ({})", self.region)),
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let execs: Vec<String> = self
            .active_executions
            .lock()
            .map(|mut g| g.drain().map(|(_, id)| id).collect())
            .unwrap_or_default();
        for id in execs {
            let _ = Self::stop_execution_on_server(
                self.client.clone(),
                self.base_path.clone(),
                self.region.clone(),
                self.credentials.clone(),
                id,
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
impl RelationalDriver for AthenaDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Athena
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let dbs = match self.active_database() {
            Some(db) => vec![db],
            None => self.list_databases(ctx).await?,
        };

        let mut namespaces = Vec::with_capacity(dbs.len());
        for db in dbs {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut tables = Vec::new();
            let mut next_token: Option<String> = None;

            for _ in 0..200 {
                let mut payload = serde_json::Map::new();
                payload.insert(
                    "CatalogName".to_string(),
                    serde_json::Value::String(self.catalog.clone()),
                );
                payload.insert(
                    "DatabaseName".to_string(),
                    serde_json::Value::String(db.clone()),
                );
                payload.insert(
                    "MaxResults".to_string(),
                    serde_json::Value::Number(serde_json::Number::from(50)),
                );
                if let Some(ref nt) = next_token {
                    payload.insert(
                        "NextToken".to_string(),
                        serde_json::Value::String(nt.clone()),
                    );
                }

                let resp = self
                    .athena_rpc(
                        "ListTableMetadata",
                        &serde_json::Value::Object(payload),
                        &ctx.cancel,
                    )
                    .await?;

                if let Some(list) = resp
                    .get("TableMetadataList")
                    .and_then(serde_json::Value::as_array)
                {
                    for item in list {
                        let Some(name) = item
                            .get("Name")
                            .and_then(serde_json::Value::as_str)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let raw_type = item
                            .get("TableType")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("EXTERNAL_TABLE")
                            .to_ascii_uppercase();
                        let kind = if raw_type.contains("VIEW") {
                            "view".to_string()
                        } else {
                            "table".to_string()
                        };

                        let mut columns = Vec::new();
                        for col_array_key in ["Columns", "PartitionKeys"] {
                            if let Some(cols) = item
                                .get(col_array_key)
                                .and_then(serde_json::Value::as_array)
                            {
                                for c in cols {
                                    let Some(cname) =
                                        c.get("Name").and_then(serde_json::Value::as_str)
                                    else {
                                        continue;
                                    };
                                    let dtype = c
                                        .get("Type")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("string")
                                        .to_string();
                                    columns.push(ColumnMeta {
                                        name: cname.to_string(),
                                        data_type: dtype,
                                        nullable: true,
                                        is_primary_key: false,
                                        default_expr: None,
                                    });
                                }
                            }
                        }

                        tables.push(TableMeta {
                            name: name.to_string(),
                            kind,
                            columns,
                            indexes: Vec::new(),
                            foreign_keys: Vec::new(),
                            parent_table: None,
                        });
                    }
                }

                let next = resp
                    .get("NextToken")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if next.is_none() || next == next_token {
                    break;
                }
                next_token = next;
            }

            namespaces.push(SchemaNamespace { name: db, tables });
        }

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

        let started = Instant::now();
        let exec_id = self
            .start_and_wait_execution(sql, ctx.request_id, &ctx.cancel)
            .await?;

        let stmts = split_statements(sql, SqlDialect::Athena);
        let is_read = stmts.is_empty() || stmts.iter().all(|s| s.kind == StatementKind::Read);

        let mut next_token: Option<String> = None;
        let mut writer_and_meta: Option<(
            ArrowPageWriter,
            Arc<Schema>,
            Vec<ColumnSummary>,
            Vec<AthenaArrowKind>,
        )> = None;
        let mut page_index = 0usize;

        loop {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut req_obj = serde_json::Map::new();
            req_obj.insert(
                "QueryExecutionId".to_string(),
                serde_json::Value::String(exec_id.clone()),
            );
            req_obj.insert(
                "MaxResults".to_string(),
                serde_json::Value::Number(serde_json::Number::from(ATHENA_MAX_RESULTS_PAGE)),
            );
            if let Some(ref nt) = next_token {
                req_obj.insert(
                    "NextToken".to_string(),
                    serde_json::Value::String(nt.clone()),
                );
            }

            let resp = self
                .athena_rpc(
                    "GetQueryResults",
                    &serde_json::Value::Object(req_obj),
                    &ctx.cancel,
                )
                .await?;

            if page_index == 0 {
                let update_count = resp.get("UpdateCount").and_then(serde_json::Value::as_u64);
                let result_set = resp.get("ResultSet");
                let meta = result_set
                    .and_then(|rs| rs.get("ResultSetMetadata"))
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                let (schema, columns, kinds) = parse_athena_schema(&meta);

                if !is_read && columns.is_empty() {
                    return Ok(RelationalExecutionOutcome::Affected {
                        rows_affected: update_count.unwrap_or(0),
                        elapsed_ms: u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                    });
                }

                let writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
                writer_and_meta = Some((writer, schema, columns, kinds));
            }

            if let Some((ref mut writer, ref schema, ref columns, ref kinds)) = writer_and_meta {
                if let Some(rows) = resp
                    .get("ResultSet")
                    .and_then(|rs| rs.get("Rows"))
                    .and_then(serde_json::Value::as_array)
                {
                    let data_rows: &[serde_json::Value] = if page_index == 0
                        && rows
                            .first()
                            .is_some_and(|first| row_is_header_row(first, columns))
                    {
                        &rows[1..]
                    } else {
                        rows.as_slice()
                    };
                    if !data_rows.is_empty() {
                        let batch = build_athena_batch(schema, kinds, data_rows)?;
                        writer.write_batch(&batch)?;
                    }
                }
            }

            page_index += 1;
            let next = resp
                .get("NextToken")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if next.is_none() || next == next_token {
                break;
            }
            next_token = next;
        }

        let (writer, _, columns, _) = writer_and_meta
            .ok_or_else(|| CairnError::protocol("Athena GetQueryResults returned no result set"))?;
        let handle = writer.finish()?;

        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let exec_id = self
            .active_executions
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&request_id));
        if let Some(id) = exec_id {
            Self::stop_execution_on_server(
                self.client.clone(),
                self.base_path.clone(),
                self.region.clone(),
                self.credentials.clone(),
                id,
            )
            .await?;
        }
        Ok(())
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        let mut dbs = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..200 {
            let mut payload = serde_json::Map::new();
            payload.insert(
                "CatalogName".to_string(),
                serde_json::Value::String(self.catalog.clone()),
            );
            payload.insert(
                "MaxResults".to_string(),
                serde_json::Value::Number(serde_json::Number::from(50)),
            );
            if let Some(ref nt) = next_token {
                payload.insert(
                    "NextToken".to_string(),
                    serde_json::Value::String(nt.clone()),
                );
            }
            let resp = self
                .athena_rpc(
                    "ListDatabases",
                    &serde_json::Value::Object(payload),
                    &ctx.cancel,
                )
                .await?;
            if let Some(list) = resp
                .get("DatabaseList")
                .and_then(serde_json::Value::as_array)
            {
                for db in list {
                    if let Some(name) = db
                        .get("Name")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        dbs.push(name.to_string());
                    }
                }
            }
            let next = resp
                .get("NextToken")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if next.is_none() || next == next_token {
                break;
            }
            next_token = next;
        }
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "Athena database name must not be empty",
            ));
        }
        if let Ok(mut guard) = self.active_database.write() {
            *guard = Some(trimmed.to_string());
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let active_db = self.active_database();
        let effective_ns = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(active_db.as_deref());
        let target = match effective_ns {
            Some(ns) => format!("{}.{}", quote_athena_ident(ns), quote_athena_ident(table)),
            None => quote_athena_ident(table),
        };
        let lines = self
            .fetch_text_lines(&format!("SHOW CREATE TABLE {target}"), &ctx.cancel)
            .await?;
        if lines.is_empty() {
            return Err(CairnError::not_found(format!(
                "Athena DDL not found for `{table}`"
            )));
        }
        Ok(lines.join("\n"))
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
        let explain_sql = explain_sql_template(SqlDialect::Athena, clean, analyze);
        let lines = self.fetch_text_lines(&explain_sql, &ctx.cancel).await?;
        let raw_plan = lines.join("\n");
        Ok(parse_text_explain_plan(
            &raw_plan,
            EngineId::Athena,
            SqlDialect::Athena,
            analyze,
        ))
    }
}
