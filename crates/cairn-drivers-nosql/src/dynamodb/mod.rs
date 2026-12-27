//! Pure-Rust Amazon DynamoDB driver (`DocumentDriver`) backed by `cairn_core::http_client`
//! and pure-Rust AWS Signature Version 4 (`sign_aws_sigv4`, zero AWS SDK bloat, zero OpenSSL).
//!
//! Capabilities & safety guarantees:
//! - Supports BOTH official AWS DynamoDB (`https://dynamodb.<region>.amazonaws.com`) and
//!   custom endpoints (`http://127.0.0.1:8000` for DynamoDB Local / LocalStack).
//! - Refuses transmitting AWS credentials over plaintext `http://` to non-loopback hosts.
//! - Introspects tables via paginated `ListTables` + bounded concurrent `DescribeTable`.
//! - Smart `Query` vs `Scan` routing with `LastEvaluatedKey` paging -> AttributeValue codec ->
//!   `0600` `NdjsonPageHandle` disk spill.
//! - Supports `PutItem`, `DeleteItem` (key-schema validated), and 25-item chunked
//!   `BatchWriteItem` with bounded exponential-backoff `UnprocessedItems` retries.
//! - Enforces Read-Only mode blocking all mutating DynamoDB actions.

pub mod codec;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::http_client::{
    format_amz_date_now, sign_aws_sigv4, AwsSigV4Params, HttpClient, HttpClientConfig, HttpRequest,
    HttpScheme, DEFAULT_HTTP_CONNECT_TIMEOUT, DEFAULT_HTTP_IO_TIMEOUT,
};
use cairn_core::tls::{ensure_rustls_ring_provider, TlsConfig};
use cairn_core::{
    default_spill_dir, now_epoch_ms, CairnError, CairnResult, CollectionMeta, DataSourceDriver,
    DocumentDriver, DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ExecutionContext,
    HealthStatus, NdjsonPageWriter, Paradigm, Redactor, SecretString, ServerMetricItem,
    ServerMetricsSnapshot,
};
use futures_util::stream::{self, StreamExt};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::http_util::{error_body_preview, upgrade_to_https_if_requested};

pub use codec::{
    build_dynamodb_find_request, build_dynamodb_key_map, decode_attribute_value,
    decode_dynamodb_item, encode_attribute_value, encode_dynamodb_item, is_typed_attribute_value,
    is_typed_dynamodb_item, is_valid_dynamodb_number_str, parse_and_encode_dynamodb_item,
    DynamoFindRequest, DynamoKeyAttr,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const DESCRIBE_CONCURRENCY: usize = 8;
const MAX_LIST_TABLES: usize = 1_000;
const MAX_METRICS_TABLES: usize = 32;
const MAX_PAGINATION_PAGES: usize = 500;
const MAX_BATCH_WRITE_ITEMS: usize = 25;
const MAX_UNPROCESSED_RETRIES: usize = 5;

/// Standard AWS regions offered in `list_databases` alongside the active configured region.
const STANDARD_AWS_REGIONS: &[&str] = &[
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-south-1",
    "ap-southeast-1",
    "ap-southeast-2",
    "eu-central-1",
    "eu-north-1",
    "eu-west-1",
    "eu-west-2",
    "ca-central-1",
    "sa-east-1",
];

/// Connection configuration for Amazon DynamoDB (real AWS or custom LocalStack / DynamoDB Local).
///
/// Implements a custom redacted `Debug` so AWS access keys, secrets, session tokens, and
/// TLS private keys are never leaked to logs.
#[derive(Clone)]
pub struct DynamoDbConnectOptions {
    /// AWS region (e.g. `"us-east-1"`, `"ap-northeast-1"`).
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: SecretString,
    pub session_token: Option<SecretString>,
    /// Optional custom endpoint URL for DynamoDB Local / LocalStack (e.g. `"http://127.0.0.1:8000"`).
    /// When `None`, connects to `https://dynamodb.<region>.amazonaws.com`.
    pub endpoint_url: Option<String>,
    /// Optional SSH tunnel local loopback address (preserves real remote TLS SNI).
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for DynamoDbConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamoDbConnectOptions")
            .field("region", &self.region)
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("tunnel_local_addr", &self.tunnel_local_addr)
            .field("tls", &self.tls)
            .field("read_only", &self.read_only)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .field("spill_dir", &self.spill_dir)
            .finish()
    }
}

struct ActiveEndpoint {
    region: String,
    client: HttpClient,
    base_path: String,
}

struct TableDescribeInfo {
    item_count: Option<u64>,
    table_size_bytes: u64,
    rcu: u64,
    wcu: u64,
    key_schema: Vec<DynamoKeyAttr>,
}

struct DynamoRequestGuard {
    request_id: Uuid,
    active: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl DynamoRequestGuard {
    fn new(
        request_id: Uuid,
        cancel: CancellationToken,
        active: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    ) -> Self {
        if let Ok(mut guard) = active.lock() {
            guard.insert(request_id, cancel);
        }
        Self { request_id, active }
    }
}

impl Drop for DynamoRequestGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async Amazon DynamoDB driver implementing `DataSourceDriver` and `DocumentDriver`.
pub struct DynamoDbDriver {
    opts: DynamoDbConnectOptions,
    endpoint: RwLock<ActiveEndpoint>,
    key_schema_cache: RwLock<HashMap<String, Vec<DynamoKeyAttr>>>,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    disconnected: AtomicBool,
}

impl DynamoDbDriver {
    /// Connect to AWS DynamoDB (or custom local emulator) and verify SigV4 authentication
    /// via `ListTables` (`Limit = 1`).
    pub async fn connect(opts: DynamoDbConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        validate_aws_region(&opts.region)?;
        if opts.access_key_id.trim().is_empty() {
            return Err(CairnError::invalid_input(
                "DynamoDB access_key_id cannot be empty",
            ));
        }
        if opts.secret_access_key.is_empty() {
            return Err(CairnError::invalid_input(
                "DynamoDB secret_access_key cannot be empty",
            ));
        }

        let endpoint = build_dynamodb_endpoint(&opts, opts.region.trim())?;
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);

        let driver = Self {
            opts,
            endpoint: RwLock::new(endpoint),
            key_schema_cache: RwLock::new(HashMap::new()),
            spill_dir,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            disconnected: AtomicBool::new(false),
        };

        // Verify connectivity & SigV4 auth with minimal 1-table probe.
        let cancel = CancellationToken::new();
        let _ = driver
            .call_target(
                "DynamoDB_20120810.ListTables",
                &serde_json::json!({ "Limit": 1 }),
                &cancel,
            )
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.opts.read_only
    }

    /// Return the currently selected AWS region.
    pub fn active_region(&self) -> CairnResult<String> {
        self.endpoint
            .read()
            .map(|e| e.region.clone())
            .map_err(|_| CairnError::internal("dynamodb endpoint lock poisoned"))
    }

    fn snapshot_endpoint(&self) -> CairnResult<(String, HttpClient, String)> {
        let guard = self
            .endpoint
            .read()
            .map_err(|_| CairnError::internal("dynamodb endpoint lock poisoned"))?;
        Ok((
            guard.region.clone(),
            guard.client.clone(),
            guard.base_path.clone(),
        ))
    }

    async fn call_target(
        &self,
        target: &str,
        body: &Value,
        cancel: &CancellationToken,
    ) -> CairnResult<Value> {
        if self.disconnected.load(Ordering::SeqCst) {
            return Err(CairnError::network("DynamoDB driver is disconnected"));
        }
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let (region, client, base_path) = self.snapshot_endpoint()?;
        let payload = serde_json::to_vec(body)?;
        let path = if base_path.is_empty() {
            "/".to_string()
        } else {
            format!("{base_path}/")
        };

        let host_header = client.config().host_header_value();
        let amz_date = format_amz_date_now();
        let extra = [
            ("Content-Type", "application/x-amz-json-1.0"),
            ("X-Amz-Target", target),
        ];

        let signed_headers = sign_aws_sigv4(&AwsSigV4Params {
            method: "POST",
            host: &host_header,
            path: &path,
            query: "",
            region: &region,
            service: "dynamodb",
            access_key_id: self.opts.access_key_id.trim(),
            secret_access_key: &self.opts.secret_access_key,
            session_token: self.opts.session_token.as_ref().filter(|s| !s.is_empty()),
            amz_date: &amz_date,
            extra_headers: &extra,
            payload: &payload,
            include_payload_sha256_header: true,
        })?;

        let req = HttpRequest::post(&path)
            .header("Content-Type", "application/x-amz-json-1.0")
            .header("X-Amz-Target", target)
            .headers(signed_headers)
            .body(payload);

        let resp = client.send(&req, cancel).await?;
        if !resp.is_success() {
            return Err(map_dynamodb_http_error(
                resp.status,
                &resp.body_string_lossy(),
            ));
        }
        if resp.body.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("DynamoDB returned invalid JSON response: {e}"))
        })
    }

    async fn list_all_table_names(&self, cancel: &CancellationToken) -> CairnResult<Vec<String>> {
        let mut names = Vec::new();
        let mut start_table: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut body = Map::new();
            body.insert("Limit".to_string(), Value::Number(100.into()));
            if let Some(ref start) = start_table {
                body.insert(
                    "ExclusiveStartTableName".to_string(),
                    Value::String(start.clone()),
                );
            }
            let resp = self
                .call_target("DynamoDB_20120810.ListTables", &Value::Object(body), cancel)
                .await?;
            if let Some(arr) = resp.get("TableNames").and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item.as_str() {
                        names.push(name.to_string());
                        if names.len() >= MAX_LIST_TABLES {
                            return Ok(names);
                        }
                    }
                }
            }
            match resp
                .get("LastEvaluatedTableName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(next) if start_table.as_deref() != Some(next) => {
                    start_table = Some(next.to_string());
                }
                _ => break,
            }
        }
        names.sort();
        Ok(names)
    }

    async fn describe_table_info(
        &self,
        table_name: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<TableDescribeInfo> {
        let resp = self
            .call_target(
                "DynamoDB_20120810.DescribeTable",
                &serde_json::json!({ "TableName": table_name }),
                cancel,
            )
            .await?;
        let table = resp.get("Table").unwrap_or(&resp);
        let item_count = table.get("ItemCount").and_then(Value::as_u64);
        let table_size_bytes = table
            .get("TableSizeBytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rcu = table
            .pointer("/ProvisionedThroughput/ReadCapacityUnits")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let wcu = table
            .pointer("/ProvisionedThroughput/WriteCapacityUnits")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let mut key_schema = Vec::new();
        if let Some(arr) = table.get("KeySchema").and_then(Value::as_array) {
            for entry in arr {
                if let (Some(attr), Some(kt)) = (
                    entry.get("AttributeName").and_then(Value::as_str),
                    entry.get("KeyType").and_then(Value::as_str),
                ) {
                    key_schema.push(DynamoKeyAttr {
                        attribute_name: attr.to_string(),
                        key_type: kt.to_string(),
                    });
                }
            }
        }

        if !key_schema.is_empty() {
            if let Ok(mut cache) = self.key_schema_cache.write() {
                cache.insert(table_name.to_string(), key_schema.clone());
            }
        }

        Ok(TableDescribeInfo {
            item_count,
            table_size_bytes,
            rcu,
            wcu,
            key_schema,
        })
    }

    async fn get_or_fetch_key_schema(
        &self,
        table_name: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<DynamoKeyAttr>> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if let Ok(cache) = self.key_schema_cache.read() {
            if let Some(schema) = cache.get(table_name) {
                return Ok(schema.clone());
            }
        }
        let info = self.describe_table_info(table_name, cancel).await?;
        Ok(info.key_schema)
    }
}

fn validate_aws_region(region: &str) -> CairnResult<()> {
    let trimmed = region.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(CairnError::invalid_input(
            "AWS region must be a lowercase slug like `us-east-1`",
        ));
    }
    Ok(())
}

fn validate_table_name(table: &str) -> CairnResult<&str> {
    let trimmed = table.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "DynamoDB table name cannot be empty",
        ));
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(CairnError::invalid_input(
            "DynamoDB table name contains invalid whitespace or control characters",
        ));
    }
    Ok(trimmed)
}

fn build_dynamodb_endpoint(
    opts: &DynamoDbConnectOptions,
    region: &str,
) -> CairnResult<ActiveEndpoint> {
    let raw_url = match opts
        .endpoint_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => custom.to_string(),
        None => format!("https://dynamodb.{region}.amazonaws.com"),
    };

    let (mut http_cfg, base_path) = HttpClientConfig::from_url(&raw_url)?;
    upgrade_to_https_if_requested(&mut http_cfg, &raw_url, opts.tls.enabled);
    let mut tls_cfg = opts.tls.clone();
    tls_cfg.enabled = matches!(http_cfg.scheme, HttpScheme::Https);
    http_cfg.tls = tls_cfg;
    http_cfg.tunnel_local_addr = opts.tunnel_local_addr;
    http_cfg.connect_timeout = opts
        .connect_timeout_ms
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_HTTP_CONNECT_TIMEOUT);
    http_cfg.io_timeout = opts
        .io_timeout_ms
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_HTTP_IO_TIMEOUT);

    // Security guardrail: never transmit AWS SigV4 credentials over plaintext HTTP to non-loopback hosts.
    if matches!(http_cfg.scheme, HttpScheme::Http) && !http_cfg.is_loopback_host() {
        return Err(CairnError::tls(
            "refusing to transmit AWS DynamoDB credentials over plaintext HTTP to a non-loopback \
             host; enable HTTPS/TLS",
        ));
    }

    let client = HttpClient::new(http_cfg)?;
    Ok(ActiveEndpoint {
        region: region.to_string(),
        client,
        base_path,
    })
}

fn map_dynamodb_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let err_type = parsed
        .as_ref()
        .and_then(|v| v.get("__type").and_then(Value::as_str))
        .unwrap_or("");
    let err_msg = parsed
        .as_ref()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("Message"))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
        .unwrap_or_else(|| error_body_preview(body));

    let full = if err_type.is_empty() {
        format!("DynamoDB HTTP {status}: {err_msg}")
    } else {
        format!("DynamoDB {err_type}: {err_msg}")
    };

    if err_type.contains("UnrecognizedClient")
        || err_type.contains("InvalidSignature")
        || err_type.contains("AccessDenied")
        || err_type.contains("ExpiredToken")
        || status == 401
        || status == 403
    {
        CairnError::auth_failed(full)
    } else if err_type.contains("ResourceNotFound") || status == 404 {
        CairnError::not_found(full)
    } else if err_type.contains("ValidationException") {
        CairnError::invalid_input(full)
    } else if status == 408 || status == 504 {
        CairnError::timeout(full)
    } else {
        CairnError::protocol(full)
    }
}

#[async_trait]
impl DataSourceDriver for DynamoDbDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::DynamoDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let _ = self
            .call_target(
                "DynamoDB_20120810.ListTables",
                &serde_json::json!({ "Limit": 1 }),
                &ctx.cancel,
            )
            .await?;
        let region = self.active_region()?;
        let mode = if self.opts.endpoint_url.is_some() {
            "custom-endpoint"
        } else {
            "aws"
        };
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("DynamoDB ({region})")),
            detail: Some(format!(
                "{mode} • {}",
                if self.opts.read_only {
                    "read-only"
                } else {
                    "read-write"
                }
            )),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        self.disconnected.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.active_requests.lock() {
            for (_, tok) in guard.drain() {
                tok.cancel();
            }
        }
        Ok(())
    }

    fn document(&self) -> Option<&dyn DocumentDriver> {
        Some(self)
    }
}

#[async_trait]
impl DocumentDriver for DynamoDbDriver {
    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut regions: BTreeSet<String> = STANDARD_AWS_REGIONS
            .iter()
            .map(|r| (*r).to_string())
            .collect();
        regions.insert(self.active_region()?);
        Ok(regions.into_iter().collect())
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        validate_aws_region(trimmed)?;
        let new_endpoint = build_dynamodb_endpoint(&self.opts, trimmed)?;
        {
            let mut guard = self
                .endpoint
                .write()
                .map_err(|_| CairnError::internal("dynamodb endpoint lock poisoned"))?;
            *guard = new_endpoint;
        }
        if let Ok(mut cache) = self.key_schema_cache.write() {
            cache.clear();
        }
        Ok(())
    }

    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let region = self.active_region()?;
        let table_names = self.list_all_table_names(&ctx.cancel).await?;

        let describe_cancel = ctx.cancel.child_token();
        let mut describe_stream = stream::iter(table_names.into_iter().map(|name| {
            let region = region.clone();
            let cancel = describe_cancel.clone();
            async move {
                let info = self.describe_table_info(&name, &cancel).await?;
                Ok::<CollectionMeta, CairnError>(CollectionMeta {
                    database: region,
                    name,
                    estimated_document_count: info.item_count,
                })
            }
        }))
        .buffer_unordered(DESCRIBE_CONCURRENCY);

        let mut results = Vec::new();
        while let Some(res) = describe_stream.next().await {
            if ctx.cancel.is_cancelled() {
                describe_cancel.cancel();
                return Err(CairnError::Cancelled);
            }
            match res {
                Ok(meta) => results.push(meta),
                Err(err) => {
                    describe_cancel.cancel();
                    return Err(err);
                }
            }
        }

        results.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(results)
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let table = validate_table_name(&spec.collection)?.to_string();
        let op_cancel = ctx.cancel.child_token();
        let _guard = DynamoRequestGuard::new(
            ctx.request_id,
            op_cancel.clone(),
            Arc::clone(&self.active_requests),
        );

        let started = Instant::now();
        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        if spec.limit == Some(0) {
            let handle = writer.finish()?;
            return Ok(DocumentExecutionOutcome {
                handle,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            });
        }

        let key_schema = self.get_or_fetch_key_schema(&table, &op_cancel).await?;
        let mut written: u64 = 0;
        let mut last_key: Option<Value> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if op_cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let remaining = spec.limit.map(|lim| lim.saturating_sub(written));
            if remaining == Some(0) {
                break;
            }
            let req = build_dynamodb_find_request(
                &table,
                &spec,
                &key_schema,
                last_key.as_ref(),
                remaining,
            )?;
            let resp = self
                .call_target(req.target, &Value::Object(req.body), &op_cancel)
                .await?;

            if let Some(items) = resp.get("Items").and_then(Value::as_array) {
                for item in items {
                    if op_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if let Some(lim) = spec.limit {
                        if written >= lim {
                            break;
                        }
                    }
                    let decoded = match item.as_object() {
                        Some(map) => Value::Object(decode_dynamodb_item(map)),
                        None => item.clone(),
                    };
                    writer.push_json_line(&serde_json::to_string(&decoded)?)?;
                    written += 1;
                }
            }

            if spec.limit.is_some_and(|lim| written >= lim) {
                break;
            }
            match resp
                .get("LastEvaluatedKey")
                .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
            {
                Some(next_key) if last_key.as_ref() != Some(next_key) => {
                    last_key = Some(next_key.clone());
                }
                _ => break,
            }
        }

        let handle = writer.finish()?;
        Ok(DocumentExecutionOutcome {
            handle,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    async fn insert_document(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        document_json: &str,
    ) -> CairnResult<String> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "DynamoDB PutItem is blocked in read-only mode",
            ));
        }
        let table = validate_table_name(collection)?;
        let encoded_item = parse_and_encode_dynamodb_item(document_json)?;
        let key_schema = self.get_or_fetch_key_schema(table, &ctx.cancel).await?;
        let body = serde_json::json!({
            "TableName": table,
            "Item": Value::Object(encoded_item.clone()),
        });
        let _ = self
            .call_target("DynamoDB_20120810.PutItem", &body, &ctx.cancel)
            .await?;

        let summary = if !key_schema.is_empty() {
            let mut key_obj = Map::new();
            for attr in &key_schema {
                if let Some(v) = encoded_item.get(&attr.attribute_name) {
                    key_obj.insert(attr.attribute_name.clone(), decode_attribute_value(v));
                }
            }
            Value::Object(key_obj).to_string()
        } else {
            format!("{table}:put_ok")
        };
        Ok(summary)
    }

    async fn replace_document(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "DynamoDB PutItem replace is blocked in read-only mode",
            ));
        }
        let table = validate_table_name(collection)?;
        let key_schema = self.get_or_fetch_key_schema(table, &ctx.cancel).await?;
        let key_map = build_dynamodb_key_map(filter_json, &key_schema)?;
        let mut item = parse_and_encode_dynamodb_item(replacement_json)?;
        // Enforce primary key immutability: reject conflicting key values in `replacement_json`
        // (which would silently create a separate item in DynamoDB) and inject any omitted keys.
        for (k, expected_val) in key_map {
            if let Some(existing) = item.get(&k) {
                if existing != &expected_val {
                    return Err(CairnError::invalid_input(format!(
                        "DynamoDB replace_document cannot mutate primary key attribute `{k}`"
                    )));
                }
            }
            item.insert(k, expected_val);
        }

        let body = serde_json::json!({
            "TableName": table,
            "Item": Value::Object(item),
        });
        let _ = self
            .call_target("DynamoDB_20120810.PutItem", &body, &ctx.cancel)
            .await?;
        Ok(1)
    }

    async fn delete_document(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "DynamoDB DeleteItem is blocked in read-only mode",
            ));
        }
        let table = validate_table_name(collection)?;
        let key_schema = self.get_or_fetch_key_schema(table, &ctx.cancel).await?;
        let key_map = build_dynamodb_key_map(filter_json, &key_schema)?;

        let body = serde_json::json!({
            "TableName": table,
            "Key": Value::Object(key_map),
            "ReturnValues": "ALL_OLD",
        });
        let resp = self
            .call_target("DynamoDB_20120810.DeleteItem", &body, &ctx.cancel)
            .await?;

        let deleted = resp
            .get("Attributes")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty());
        Ok(u64::from(deleted))
    }

    async fn insert_documents_batch(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "DynamoDB BatchWriteItem is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }
        let table = validate_table_name(collection)?;

        // Encode & validate all items upfront before issuing any BatchWriteItem RPC.
        let mut put_requests = Vec::with_capacity(documents_json.len());
        for doc_str in documents_json {
            let item = parse_and_encode_dynamodb_item(doc_str)?;
            put_requests.push(serde_json::json!({
                "PutRequest": { "Item": Value::Object(item) }
            }));
        }

        let mut inserted = 0u64;
        for chunk in put_requests.chunks(MAX_BATCH_WRITE_ITEMS) {
            let mut pending: Vec<Value> = chunk.to_vec();
            let mut attempt = 0usize;

            loop {
                if ctx.cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                let sent_count = pending.len();
                let mut req_items = Map::new();
                req_items.insert(table.to_string(), Value::Array(pending));
                let body = serde_json::json!({ "RequestItems": Value::Object(req_items) });

                let resp = self
                    .call_target("DynamoDB_20120810.BatchWriteItem", &body, &ctx.cancel)
                    .await?;

                let unprocessed = resp
                    .get("UnprocessedItems")
                    .and_then(|u| u.get(table))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();

                let processed_now = sent_count.saturating_sub(unprocessed.len());
                inserted = inserted.saturating_add(processed_now as u64);

                if unprocessed.is_empty() {
                    break;
                }
                attempt += 1;
                if attempt > MAX_UNPROCESSED_RETRIES {
                    return Err(CairnError::protocol(format!(
                        "DynamoDB BatchWriteItem left {} unprocessed items after {} retries",
                        unprocessed.len(),
                        MAX_UNPROCESSED_RETRIES
                    )));
                }
                pending = unprocessed;
                let backoff = Duration::from_millis(25u64.saturating_mul(1u64 << (attempt - 1)));
                tokio::select! {
                    _ = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                    _ = tokio::time::sleep(backoff) => {}
                }
            }
        }

        Ok(inserted)
    }

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()> {
        if let Ok(guard) = self.active_requests.lock() {
            if let Some(tok) = guard.get(&request_id) {
                tok.cancel();
            }
        }
        Ok(())
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let region = self.active_region()?;
        let table_names = self.list_all_table_names(&ctx.cancel).await?;
        let total_tables = table_names.len();

        let describe_cancel = ctx.cancel.child_token();
        let mut describe_stream = stream::iter(
            table_names
                .into_iter()
                .take(MAX_METRICS_TABLES)
                .map(|name| {
                    let cancel = describe_cancel.clone();
                    async move { self.describe_table_info(&name, &cancel).await }
                }),
        )
        .buffer_unordered(DESCRIBE_CONCURRENCY);

        let mut described = Vec::new();
        while let Some(res) = describe_stream.next().await {
            if ctx.cancel.is_cancelled() {
                describe_cancel.cancel();
                return Err(CairnError::Cancelled);
            }
            match res {
                Ok(info) => described.push(info),
                Err(err) => {
                    describe_cancel.cancel();
                    return Err(err);
                }
            }
        }

        let mut total_items = 0u64;
        let mut total_size_bytes = 0u64;
        let mut total_rcu = 0u64;
        let mut total_wcu = 0u64;
        for info in &described {
            total_items = total_items.saturating_add(info.item_count.unwrap_or(0));
            total_size_bytes = total_size_bytes.saturating_add(info.table_size_bytes);
            total_rcu = total_rcu.saturating_add(info.rcu);
            total_wcu = total_wcu.saturating_add(info.wcu);
        }

        let metrics = vec![
            ServerMetricItem {
                key: "region".to_string(),
                label: "AWS Region".to_string(),
                value: region.clone(),
                unit: None,
                category: "Server".to_string(),
            },
            ServerMetricItem {
                key: "table_count".to_string(),
                label: "Tables".to_string(),
                value: total_tables.to_string(),
                unit: None,
                category: "Storage".to_string(),
            },
            ServerMetricItem {
                key: "total_items".to_string(),
                label: "Estimated Items".to_string(),
                value: total_items.to_string(),
                unit: None,
                category: "Storage".to_string(),
            },
            ServerMetricItem {
                key: "table_size_bytes".to_string(),
                label: "Total Table Size".to_string(),
                value: total_size_bytes.to_string(),
                unit: Some("bytes".to_string()),
                category: "Storage".to_string(),
            },
            ServerMetricItem {
                key: "provisioned_rcu".to_string(),
                label: "Provisioned RCU".to_string(),
                value: total_rcu.to_string(),
                unit: Some("RCU".to_string()),
                category: "Throughput".to_string(),
            },
            ServerMetricItem {
                key: "provisioned_wcu".to_string(),
                label: "Provisioned WCU".to_string(),
                value: total_wcu.to_string(),
                unit: Some("WCU".to_string()),
                category: "Throughput".to_string(),
            },
        ];

        let summary = format!(
            "DynamoDB ({region}) • {total_tables} tables • {total_items} items • {total_size_bytes} bytes"
        );
        Ok(ServerMetricsSnapshot {
            engine: EngineId::DynamoDb,
            summary,
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }
}
