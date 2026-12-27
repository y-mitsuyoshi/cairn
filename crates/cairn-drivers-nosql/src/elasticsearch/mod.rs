//! Pure-Rust Elasticsearch / OpenSearch driver (`DocumentDriver`) backed by
//! `cairn_core::http_client` (HTTP/1.1 + `rustls`, zero OpenSSL, zero external HTTP crates).
//!
//! Capabilities & safety guarantees:
//! - Auto-detects Elasticsearch vs OpenSearch on `GET /`.
//! - Supports `None`, `Basic`, `ApiKey`, and `Bearer` authentication (all redacted in `Debug`,
//!   and refused over plaintext `http://` to non-loopback hosts).
//! - Spills `_search` and aggregation results to `0600` `NdjsonPageHandle` files.
//! - Supports `_doc` CRUD and 1,000-doc chunked `_bulk` inserts.
//! - Enforces Read-Only mode blocking `_doc` writes, `_bulk`, and cluster `_tasks/_cancel`.
//! - Supports real query cancellation via `X-Opaque-Id` + `/_tasks/{id}/_cancel`.

pub mod protocol;

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::http_client::{
    encode_basic_auth, percent_encode_path_segment, HttpClient, HttpClientConfig, HttpRequest,
    HttpResponse, HttpScheme, DEFAULT_HTTP_CONNECT_TIMEOUT, DEFAULT_HTTP_IO_TIMEOUT,
};
use cairn_core::tls::{ensure_rustls_ring_provider, TlsConfig};
use cairn_core::{
    default_spill_dir, CairnError, CairnResult, CollectionMeta, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ExecutionContext, HealthStatus,
    NdjsonPageWriter, Paradigm, Redactor, SecretString, ServerMetricsSnapshot, ServerProcessEntry,
};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::http_util::{error_body_preview, upgrade_to_https_if_requested};

pub use protocol::{
    build_es_aggregate_body, build_es_bulk_ndjson, build_es_metrics_snapshot,
    build_es_paginated_search_plan, build_es_search_body, ensure_es_deterministic_sort,
    extract_es_doc_id_from_filter, extract_es_exact_total_hits, extract_es_last_hit_sort,
    extract_es_search_hits, find_es_task_id_by_opaque_id, find_es_task_ids_by_opaque_id,
    parse_cat_indices, parse_es_document_body, parse_es_root_info, parse_es_tasks,
    validate_es_doc_id, validate_es_index, validate_es_task_id, EsClusterInfo, EsSearchPlan,
    DEFAULT_ES_SEARCH_SIZE, MAX_ES_RESULT_WINDOW, MAX_ES_SEARCH_SIZE,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const BULK_CHUNK_SIZE: usize = 1_000;
const MAX_ES_PAGINATION_PAGES: usize = 500;

/// Authentication scheme for Elasticsearch / OpenSearch.
#[derive(Clone, Default)]
pub enum ElasticsearchAuth {
    #[default]
    None,
    Basic {
        username: String,
        password: SecretString,
    },
    /// Elasticsearch `ApiKey <base64_encoded_id:key>` token.
    ApiKey(SecretString),
    /// Bearer JWT / OAuth2 token.
    Bearer(SecretString),
}

impl ElasticsearchAuth {
    fn has_credentials(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn authorization_header(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Basic { username, password } => {
                Some(encode_basic_auth(username, password.expose()))
            }
            Self::ApiKey(key) => {
                let raw = key.expose().trim();
                if raw.starts_with("ApiKey ") {
                    Some(raw.to_string())
                } else {
                    Some(format!("ApiKey {raw}"))
                }
            }
            Self::Bearer(tok) => {
                let raw = tok.expose().trim();
                if raw.starts_with("Bearer ") {
                    Some(raw.to_string())
                } else {
                    Some(format!("Bearer {raw}"))
                }
            }
        }
    }
}

impl fmt::Debug for ElasticsearchAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("ElasticsearchAuth::None"),
            Self::Basic { username, .. } => f
                .debug_struct("ElasticsearchAuth::Basic")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::ApiKey(_) => f.write_str("ElasticsearchAuth::ApiKey([REDACTED])"),
            Self::Bearer(_) => f.write_str("ElasticsearchAuth::Bearer([REDACTED])"),
        }
    }
}

/// Connection configuration for Elasticsearch / OpenSearch.
///
/// Implements a custom redacted `Debug` so API keys, passwords, and TLS private keys never leak.
#[derive(Clone)]
pub struct ElasticsearchConnectOptions {
    /// Endpoint URL (`https://host:9200` or `http://127.0.0.1:9200`, optional base path).
    pub endpoint_url: String,
    pub auth: ElasticsearchAuth,
    /// Optional SSH tunnel local loopback address (preserves real remote TLS SNI).
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for ElasticsearchConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElasticsearchConnectOptions")
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("auth", &self.auth)
            .field("tunnel_local_addr", &self.tunnel_local_addr)
            .field("tls", &self.tls)
            .field("read_only", &self.read_only)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .field("spill_dir", &self.spill_dir)
            .finish()
    }
}

struct ActiveEsRequest {
    opaque_id: String,
    cancel: CancellationToken,
}

struct EsRequestGuard {
    request_id: Uuid,
    done: CancellationToken,
    active: Arc<Mutex<HashMap<Uuid, ActiveEsRequest>>>,
}

impl EsRequestGuard {
    fn new(
        request_id: Uuid,
        opaque_id: String,
        cancel: CancellationToken,
        done: CancellationToken,
        active: Arc<Mutex<HashMap<Uuid, ActiveEsRequest>>>,
    ) -> Self {
        if let Ok(mut guard) = active.lock() {
            guard.insert(request_id, ActiveEsRequest { opaque_id, cancel });
        }
        Self {
            request_id,
            done,
            active,
        }
    }
}

impl Drop for EsRequestGuard {
    fn drop(&mut self) {
        self.done.cancel();
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async Elasticsearch / OpenSearch driver implementing `DataSourceDriver`
/// and `DocumentDriver`.
pub struct ElasticsearchDriver {
    client: HttpClient,
    base_path: String,
    auth: ElasticsearchAuth,
    read_only: bool,
    spill_dir: PathBuf,
    cluster_info: RwLock<EsClusterInfo>,
    active_requests: Arc<Mutex<HashMap<Uuid, ActiveEsRequest>>>,
    disconnected: AtomicBool,
}

impl ElasticsearchDriver {
    /// Connect to Elasticsearch or OpenSearch, verify connectivity via `GET /`, and
    /// auto-detect cluster distribution and version.
    pub async fn connect(opts: ElasticsearchConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let (mut http_cfg, base_path) = HttpClientConfig::from_url(&opts.endpoint_url)?;
        upgrade_to_https_if_requested(&mut http_cfg, &opts.endpoint_url, opts.tls.enabled);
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

        // Security guardrail: never transmit credentials over plaintext HTTP to non-loopback hosts.
        if opts.auth.has_credentials()
            && matches!(http_cfg.scheme, HttpScheme::Http)
            && !http_cfg.is_loopback_host()
        {
            return Err(CairnError::tls(
                "refusing to transmit Elasticsearch/OpenSearch credentials over plaintext HTTP \
                 to a non-loopback host; enable HTTPS/TLS",
            ));
        }

        let client = HttpClient::new(http_cfg)?;
        let driver = Self {
            client,
            base_path,
            auth: opts.auth,
            read_only: opts.read_only,
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            cluster_info: RwLock::new(EsClusterInfo {
                distribution: "Elasticsearch".to_string(),
                version: "unknown".to_string(),
                cluster_name: "elasticsearch".to_string(),
                node_name: "node".to_string(),
            }),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            disconnected: AtomicBool::new(false),
        };

        let cancel = CancellationToken::new();
        let root_json = driver.send_json(HttpRequest::get("/"), &cancel).await?;
        let info = parse_es_root_info(&root_json);
        if let Ok(mut guard) = driver.cluster_info.write() {
            *guard = info;
        }

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Return the auto-detected cluster info (Elasticsearch vs OpenSearch, version, cluster name).
    pub fn cluster_info(&self) -> EsClusterInfo {
        self.cluster_info
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| EsClusterInfo {
                distribution: "Elasticsearch".to_string(),
                version: "unknown".to_string(),
                cluster_name: "elasticsearch".to_string(),
                node_name: "node".to_string(),
            })
    }

    fn full_path(&self, suffix: &str) -> String {
        if self.base_path.is_empty() {
            suffix.to_string()
        } else {
            format!("{}{suffix}", self.base_path)
        }
    }

    fn decorate_request(&self, mut req: HttpRequest) -> HttpRequest {
        req.path_and_query = self.full_path(&req.path_and_query);
        req = req.header("Accept", "application/json");
        if let Some(auth_val) = self.auth.authorization_header() {
            req = req.header("Authorization", auth_val);
        }
        req
    }

    async fn send_raw(
        &self,
        req: HttpRequest,
        cancel: &CancellationToken,
    ) -> CairnResult<HttpResponse> {
        if self.disconnected.load(Ordering::SeqCst) {
            return Err(CairnError::network("Elasticsearch driver is disconnected"));
        }
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let decorated = self.decorate_request(req);
        self.client.send(&decorated, cancel).await
    }

    async fn send_json(&self, req: HttpRequest, cancel: &CancellationToken) -> CairnResult<Value> {
        let resp = self.send_raw(req, cancel).await?;
        if !resp.is_success() {
            return Err(map_es_http_error(resp.status, &resp.body_string_lossy()));
        }
        if resp.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("Elasticsearch returned invalid JSON response: {e}"))
        })
    }

    async fn cancel_by_opaque_id(
        client: &HttpClient,
        base_path: &str,
        auth: &ElasticsearchAuth,
        opaque_id: &str,
    ) {
        let cancel = CancellationToken::new();
        let mut req =
            HttpRequest::get(format!("{base_path}/_tasks?detailed=true&actions=*search*"))
                .header("Accept", "application/json");
        if let Some(auth_val) = auth.authorization_header() {
            req = req.header("Authorization", auth_val);
        }
        let Ok(resp) = client.send(&req, &cancel).await else {
            return;
        };
        if !resp.is_success() {
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<Value>(&resp.body) else {
            return;
        };
        // Cancel EVERY task tagged with our `X-Opaque-Id` (parent search + shard subtasks).
        for task_id in find_es_task_ids_by_opaque_id(&parsed, opaque_id) {
            let encoded_id = percent_encode_path_segment(&task_id);
            let mut cancel_req =
                HttpRequest::post(format!("{base_path}/_tasks/{encoded_id}/_cancel"))
                    .header("Accept", "application/json");
            if let Some(auth_val) = auth.authorization_header() {
                cancel_req = cancel_req.header("Authorization", auth_val);
            }
            let _ = client.send(&cancel_req, &cancel).await;
        }
    }

    fn spawn_opaque_cancel_watcher(
        &self,
        op_cancel: CancellationToken,
        done: CancellationToken,
        opaque_id: String,
    ) {
        let client = self.client.clone();
        let base_path = self.base_path.clone();
        let auth = self.auth.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = op_cancel.cancelled() => {
                    Self::cancel_by_opaque_id(&client, &base_path, &auth, &opaque_id).await;
                }
                _ = done.cancelled() => {
                    if op_cancel.is_cancelled() {
                        Self::cancel_by_opaque_id(&client, &base_path, &auth, &opaque_id).await;
                    }
                }
            }
        });
    }
}

fn map_es_http_error(status: u16, body: &str) -> CairnError {
    let extracted = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/reason")
                .or_else(|| v.pointer("/error/type"))
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| error_body_preview(body));

    let msg = format!("Elasticsearch HTTP {status}: {extracted}");
    match status {
        401 | 403 => CairnError::auth_failed(msg),
        404 => CairnError::not_found(msg),
        408 | 504 => CairnError::timeout(msg),
        _ => CairnError::protocol(msg),
    }
}

#[async_trait]
impl DataSourceDriver for ElasticsearchDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Elasticsearch
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let root_json = self.send_json(HttpRequest::get("/"), &ctx.cancel).await?;
        let info = parse_es_root_info(&root_json);
        if let Ok(mut guard) = self.cluster_info.write() {
            *guard = info.clone();
        }
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("{} {}", info.distribution, info.version)),
            detail: Some(format!(
                "cluster={} ({})",
                info.cluster_name,
                if self.read_only {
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
            for (_, req) in guard.drain() {
                req.cancel.cancel();
            }
        }
        Ok(())
    }

    fn document(&self) -> Option<&dyn DocumentDriver> {
        Some(self)
    }
}

#[async_trait]
impl DocumentDriver for ElasticsearchDriver {
    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        Ok(vec![self.cluster_info().cluster_name])
    }

    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        let path = "/_cat/indices?format=json&h=index,docs.count,store.size,status,health";
        let body = self.send_json(HttpRequest::get(path), &ctx.cancel).await?;
        let cluster = self.cluster_info().cluster_name;
        parse_cat_indices(&body, &cluster)
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let index = validate_es_index(&spec.collection)?;
        let encoded_index = percent_encode_path_segment(index);
        if spec.limit == Some(0) {
            // An explicit zero limit returns zero documents (never "everything").
            let handle = NdjsonPageWriter::create(&self.spill_dir)?.finish()?;
            return Ok(DocumentExecutionOutcome {
                handle,
                elapsed_ms: 0,
            });
        }
        let plan = build_es_paginated_search_plan(&spec)?;
        let opaque_id = format!("cairn_req:{}", ctx.request_id);

        let op_cancel = ctx.cancel.child_token();
        let done = CancellationToken::new();
        let _guard = EsRequestGuard::new(
            ctx.request_id,
            opaque_id.clone(),
            op_cancel.clone(),
            done.clone(),
            Arc::clone(&self.active_requests),
        );
        self.spawn_opaque_cancel_watcher(op_cancel.clone(), done, opaque_id.clone());

        let started = Instant::now();
        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        let mut page_body = plan.body;
        let mut written = 0u64;
        let mut total_raw_seen = 0u64;
        let mut current_from = plan.initial_from;
        let mut prev_search_after: Option<Vec<Value>> = None;

        for _ in 0..MAX_ES_PAGINATION_PAGES {
            if op_cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }

            let requested_size = page_body
                .get("size")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_ES_SEARCH_SIZE);

            let req = HttpRequest::post(format!("/{encoded_index}/_search"))
                .header("X-Opaque-Id", opaque_id.clone())
                .json_body(serde_json::to_string(&Value::Object(page_body.clone()))?);

            let resp_json = self.send_json(req, &op_cancel).await?;
            let raw_hits_len = resp_json
                .get("hits")
                .and_then(|h| h.get("hits"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let docs = extract_es_search_hits(&resp_json);

            for doc in docs {
                if op_cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                if plan.target_limit.is_some_and(|lim| written >= lim) {
                    break;
                }
                writer.push_json_line(&serde_json::to_string(&doc)?)?;
                written = written.saturating_add(1);
            }

            total_raw_seen = total_raw_seen.saturating_add(raw_hits_len as u64);

            if raw_hits_len == 0
                || plan.explicit_search_after
                || requested_size == 0
                || plan.target_limit.is_some_and(|lim| written >= lim)
                || (raw_hits_len as u64) < requested_size
            {
                break;
            }

            if let Some(exact_total) = extract_es_exact_total_hits(&resp_json) {
                if plan.initial_from.saturating_add(total_raw_seen) >= exact_total {
                    break;
                }
            }

            let next_page_size = match plan.target_limit {
                Some(lim) => lim.saturating_sub(written).clamp(1, MAX_ES_SEARCH_SIZE),
                None => DEFAULT_ES_SEARCH_SIZE,
            };

            if let Some(last_sort) = extract_es_last_hit_sort(&resp_json) {
                // Prefer `search_after` continuation (scales past MAX_ES_RESULT_WINDOW).
                if prev_search_after.as_ref() == Some(&last_sort) {
                    break;
                }
                prev_search_after = Some(last_sort.clone());
                page_body.remove("from");
                page_body.insert("search_after".to_string(), Value::Array(last_sort));
                page_body.insert("size".to_string(), Value::Number(next_page_size.into()));
            } else {
                // Fallback to `from`/`size` paging within Elasticsearch's result window when
                // the server omits per-hit `sort` values.
                current_from = current_from.saturating_add(raw_hits_len as u64);
                if current_from >= MAX_ES_RESULT_WINDOW {
                    break;
                }
                let bounded_size = next_page_size.min(MAX_ES_RESULT_WINDOW - current_from);
                if bounded_size == 0 {
                    break;
                }
                page_body.insert("from".to_string(), Value::Number(current_from.into()));
                page_body.insert("size".to_string(), Value::Number(bounded_size.into()));
            }
        }

        let handle = writer.finish()?;

        Ok(DocumentExecutionOutcome {
            handle,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    async fn execute_aggregate(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        pipeline_json: &str,
        max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let index = validate_es_index(collection)?;
        let encoded_index = percent_encode_path_segment(index);
        let agg_body = build_es_aggregate_body(pipeline_json, max_time_ms)?;
        let opaque_id = format!("cairn_req:{}", ctx.request_id);

        let op_cancel = ctx.cancel.child_token();
        let done = CancellationToken::new();
        let _guard = EsRequestGuard::new(
            ctx.request_id,
            opaque_id.clone(),
            op_cancel.clone(),
            done.clone(),
            Arc::clone(&self.active_requests),
        );
        self.spawn_opaque_cancel_watcher(op_cancel.clone(), done, opaque_id.clone());

        let started = Instant::now();
        let req = HttpRequest::post(format!("/{encoded_index}/_search"))
            .header("X-Opaque-Id", opaque_id)
            .json_body(serde_json::to_string(&agg_body)?);

        let resp_json = self.send_json(req, &op_cancel).await?;
        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;

        if let Some(Value::Object(aggs)) = resp_json.get("aggregations") {
            for (agg_name, agg_val) in aggs {
                if op_cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                if let Some(buckets) = agg_val.get("buckets").and_then(Value::as_array) {
                    for bucket in buckets {
                        let mut row = Map::new();
                        row.insert("_aggregation".to_string(), Value::String(agg_name.clone()));
                        if let Value::Object(bmap) = bucket {
                            for (bk, bv) in bmap {
                                row.insert(bk.clone(), bv.clone());
                            }
                        } else {
                            row.insert("bucket".to_string(), bucket.clone());
                        }
                        writer.push_json_line(&serde_json::to_string(&Value::Object(row))?)?;
                    }
                } else {
                    let mut row = Map::new();
                    row.insert("_aggregation".to_string(), Value::String(agg_name.clone()));
                    row.insert("result".to_string(), agg_val.clone());
                    writer.push_json_line(&serde_json::to_string(&Value::Object(row))?)?;
                }
            }
        } else {
            writer.push_json_line(&serde_json::to_string(&resp_json)?)?;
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
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Elasticsearch insert_document is blocked in read-only mode",
            ));
        }
        let index = validate_es_index(collection)?;
        let encoded_index = percent_encode_path_segment(index);
        let (doc_id, body) = parse_es_document_body(document_json)?;
        let body_str = serde_json::to_string(&Value::Object(body))?;

        let req = match doc_id {
            Some(ref id) => {
                let encoded_id = percent_encode_path_segment(id);
                HttpRequest::put(format!(
                    "/{encoded_index}/_doc/{encoded_id}?refresh=wait_for"
                ))
                .json_body(body_str)
            }
            None => HttpRequest::post(format!("/{encoded_index}/_doc?refresh=wait_for"))
                .json_body(body_str),
        };

        let resp = self.send_json(req, &ctx.cancel).await?;
        let assigned_id = resp
            .get("_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(doc_id)
            .unwrap_or_default();
        Ok(assigned_id)
    }

    async fn replace_document(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Elasticsearch replace_document is blocked in read-only mode",
            ));
        }
        let index = validate_es_index(collection)?;
        let doc_id = extract_es_doc_id_from_filter(filter_json)?;
        let (_ignored_id, body) = parse_es_document_body(replacement_json)?;

        let encoded_index = percent_encode_path_segment(index);
        let encoded_id = percent_encode_path_segment(&doc_id);
        let req = HttpRequest::put(format!(
            "/{encoded_index}/_doc/{encoded_id}?refresh=wait_for"
        ))
        .json_body(serde_json::to_string(&Value::Object(body))?);
        let _ = self.send_json(req, &ctx.cancel).await?;
        Ok(1)
    }

    async fn delete_document(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Elasticsearch delete_document is blocked in read-only mode",
            ));
        }
        let index = validate_es_index(collection)?;
        let doc_id = extract_es_doc_id_from_filter(filter_json)?;
        let encoded_index = percent_encode_path_segment(index);
        let encoded_id = percent_encode_path_segment(&doc_id);

        let resp = self
            .send_raw(
                HttpRequest::delete(format!(
                    "/{encoded_index}/_doc/{encoded_id}?refresh=wait_for"
                )),
                &ctx.cancel,
            )
            .await?;
        if resp.status == 404 {
            return Ok(0);
        }
        if !resp.is_success() {
            return Err(map_es_http_error(resp.status, &resp.body_string_lossy()));
        }
        Ok(1)
    }

    async fn insert_documents_batch(
        &self,
        ctx: &ExecutionContext,
        _database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Elasticsearch _bulk insert is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }
        let index = validate_es_index(collection)?;

        // Validate every document upfront before sending any chunk.
        for doc_str in documents_json {
            let _ = parse_es_document_body(doc_str)?;
        }

        let mut inserted = 0u64;
        for chunk in documents_json.chunks(BULK_CHUNK_SIZE) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let ndjson = build_es_bulk_ndjson(index, chunk)?;
            let req = HttpRequest::post("/_bulk?refresh=wait_for")
                .header("Content-Type", "application/x-ndjson")
                .body(ndjson.into_bytes());
            let resp = self.send_json(req, &ctx.cancel).await?;

            if resp.get("errors").and_then(Value::as_bool).unwrap_or(false) {
                let reason = resp
                    .get("items")
                    .and_then(Value::as_array)
                    .and_then(|items| {
                        items.iter().find_map(|item| {
                            item.get("index")
                                .and_then(|i| i.get("error"))
                                .map(|e| e.to_string())
                        })
                    })
                    .unwrap_or_else(|| "one or more bulk items failed".to_string());
                return Err(CairnError::protocol(format!(
                    "Elasticsearch _bulk write reported errors: {reason}"
                )));
            }
            inserted = inserted.saturating_add(chunk.len() as u64);
        }
        Ok(inserted)
    }

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()> {
        let target = self.active_requests.lock().ok().and_then(|guard| {
            guard
                .get(&request_id)
                .map(|r| (r.opaque_id.clone(), r.cancel.clone()))
        });
        if let Some((opaque_id, token)) = target {
            token.cancel();
            Self::cancel_by_opaque_id(&self.client, &self.base_path, &self.auth, &opaque_id).await;
        }
        Ok(())
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        let resp = self
            .send_json(HttpRequest::get("/_tasks?detailed=true"), &ctx.cancel)
            .await?;
        Ok(parse_es_tasks(&resp))
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Elasticsearch task cancellation is blocked in read-only mode",
            ));
        }
        let task_id = validate_es_task_id(process_id)?;
        let encoded = percent_encode_path_segment(task_id);
        let resp = self
            .send_raw(
                HttpRequest::post(format!("/_tasks/{encoded}/_cancel")),
                &ctx.cancel,
            )
            .await?;
        if resp.status == 404 {
            return Ok(false);
        }
        if !resp.is_success() {
            return Err(map_es_http_error(resp.status, &resp.body_string_lossy()));
        }
        Ok(true)
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        let health = self
            .send_json(HttpRequest::get("/_cluster/health"), &ctx.cancel)
            .await?;
        let node_stats = self
            .send_json(HttpRequest::get("/_nodes/stats/jvm,indices"), &ctx.cancel)
            .await
            .ok();
        let info = self.cluster_info();
        Ok(build_es_metrics_snapshot(
            &info,
            &health,
            node_stats.as_ref(),
        ))
    }
}
