//! Pure-Rust Apache CouchDB REST/Mango driver (`DocumentDriver`) backed by
//! `cairn_core::http_client` (HTTP/1.1 + `rustls`, zero OpenSSL, zero external HTTP crates).
//!
//! Capabilities & safety guarantees:
//! - Supports `None`, `Basic`, and `Bearer` auth (redacted in `Debug`, refused over plaintext
//!   `http://` to non-loopback hosts).
//! - Lists databases via `/_all_dbs` and collection counts in a single RTT via `POST /_dbs_info`.
//! - Empty filter executes `GET /{db}/_all_docs?include_docs=true`; non-empty selector executes
//!   `POST /{db}/_find` Mango bookmark pagination -> `0600` `NdjsonPageHandle` disk spill.
//! - CRUD (`PUT`/`DELETE`) automatically resolves `_rev` via `HEAD` `ETag` when omitted.
//! - Supports `_bulk_docs` batch inserts, `/_active_tasks` process inspection, and
//!   `/_node/_local/_stats` metrics.
//! - Enforces Read-Only mode blocking all writes and percent-encodes all db/doc IDs.

pub mod protocol;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::http_client::{
    encode_basic_auth, percent_encode_path_segment, percent_encode_query_component, HttpClient,
    HttpClientConfig, HttpRequest, HttpResponse, HttpScheme, DEFAULT_HTTP_CONNECT_TIMEOUT,
    DEFAULT_HTTP_IO_TIMEOUT,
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
    build_couchdb_mango_body, build_couchdb_metrics_snapshot, encode_couchdb_doc_id_path,
    extract_couchdb_id_and_rev, is_empty_couchdb_filter, parse_couchdb_active_tasks,
    parse_couchdb_dbs_info, parse_couchdb_etag_rev, validate_couchdb_db_name,
    validate_couchdb_doc_id, DEFAULT_COUCHDB_PAGE_SIZE,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const BULK_DOCS_CHUNK_SIZE: usize = 1_000;
const ALL_DBS_PAGE_SIZE: usize = 500;
const MAX_ALL_DBS_PAGES: usize = 200;
const DBS_INFO_CHUNK_SIZE: usize = 100;
const MAX_MANGO_PAGES: usize = 500;

/// Authentication scheme for Apache CouchDB.
#[derive(Clone, Default)]
pub enum CouchDbAuth {
    #[default]
    None,
    Basic {
        username: String,
        password: SecretString,
    },
    Bearer(SecretString),
}

impl CouchDbAuth {
    fn has_credentials(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn authorization_header(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Basic { username, password } => {
                Some(encode_basic_auth(username, password.expose()))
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

impl fmt::Debug for CouchDbAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("CouchDbAuth::None"),
            Self::Basic { username, .. } => f
                .debug_struct("CouchDbAuth::Basic")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Bearer(_) => f.write_str("CouchDbAuth::Bearer([REDACTED])"),
        }
    }
}

/// Connection configuration for Apache CouchDB.
///
/// Implements a custom redacted `Debug` so passwords, bearer tokens, and TLS keys never leak.
#[derive(Clone)]
pub struct CouchDbConnectOptions {
    /// Endpoint URL (`https://host:6984` or `http://127.0.0.1:5984`, optional base path).
    pub endpoint_url: String,
    pub default_database: Option<String>,
    pub auth: CouchDbAuth,
    /// Optional SSH tunnel local loopback address (preserves real remote TLS SNI).
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for CouchDbConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CouchDbConnectOptions")
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("default_database", &self.default_database)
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

struct CouchRequestGuard {
    request_id: Uuid,
    active: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl CouchRequestGuard {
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

impl Drop for CouchRequestGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async Apache CouchDB driver implementing `DataSourceDriver` and `DocumentDriver`.
pub struct CouchDbDriver {
    client: HttpClient,
    base_path: String,
    auth: CouchDbAuth,
    read_only: bool,
    active_database: RwLock<Option<String>>,
    server_version: RwLock<String>,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    disconnected: AtomicBool,
}

impl CouchDbDriver {
    /// Connect to Apache CouchDB and verify the server banner via `GET /`.
    pub async fn connect(opts: CouchDbConnectOptions) -> CairnResult<Self> {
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
                "refusing to transmit CouchDB credentials over plaintext HTTP to a non-loopback \
                 host; enable HTTPS/TLS",
            ));
        }

        let client = HttpClient::new(http_cfg)?;
        let driver = Self {
            client,
            base_path,
            auth: opts.auth,
            read_only: opts.read_only,
            active_database: RwLock::new(
                opts.default_database
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            ),
            server_version: RwLock::new("unknown".to_string()),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            disconnected: AtomicBool::new(false),
        };

        let cancel = CancellationToken::new();
        let root = driver.send_json(HttpRequest::get("/"), &cancel).await?;
        let ver = root
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        if let Ok(mut guard) = driver.server_version.write() {
            *guard = ver;
        }

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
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
            return Err(CairnError::network("CouchDB driver is disconnected"));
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
            return Err(map_couchdb_http_error(
                resp.status,
                &resp.body_string_lossy(),
            ));
        }
        if resp.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("CouchDB returned invalid JSON response: {e}"))
        })
    }

    fn resolve_target_db(&self, database: &str, collection: &str) -> CairnResult<String> {
        let candidate = if !collection.is_empty() {
            collection.to_string()
        } else if !database.is_empty() {
            database.to_string()
        } else {
            self.active_database
                .read()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_default()
        };
        let valid = validate_couchdb_db_name(&candidate)?;
        Ok(valid.to_string())
    }

    /// Resolve a document's current `_rev` via `HEAD /{db}/{id}` `ETag` header.
    /// Returns `Ok(None)` when the document returns HTTP 404.
    async fn head_document_rev(
        &self,
        encoded_db: &str,
        encoded_id: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Option<String>> {
        let resp = self
            .send_raw(
                HttpRequest::head(format!("/{encoded_db}/{encoded_id}")),
                cancel,
            )
            .await?;
        if resp.status == 404 {
            return Ok(None);
        }
        if !resp.is_success() {
            return Err(map_couchdb_http_error(
                resp.status,
                &resp.body_string_lossy(),
            ));
        }
        let rev = resp
            .header("etag")
            .and_then(parse_couchdb_etag_rev)
            .ok_or_else(|| {
                CairnError::protocol("CouchDB HEAD response did not include an ETag revision")
            })?;
        Ok(Some(rev))
    }
}

fn map_couchdb_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let err = parsed
        .as_ref()
        .and_then(|v| v.get("error").and_then(Value::as_str))
        .unwrap_or("");
    let reason = parsed
        .as_ref()
        .and_then(|v| v.get("reason").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| error_body_preview(body));

    let msg = if err.is_empty() {
        format!("CouchDB HTTP {status}: {reason}")
    } else {
        format!("CouchDB HTTP {status} ({err}): {reason}")
    };

    match status {
        401 | 403 => CairnError::auth_failed(msg),
        404 => CairnError::not_found(msg),
        408 | 504 => CairnError::timeout(msg),
        400 => CairnError::invalid_input(msg),
        _ => CairnError::protocol(msg),
    }
}

#[async_trait]
impl DataSourceDriver for CouchDbDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::CouchDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let root = self.send_json(HttpRequest::get("/"), &ctx.cancel).await?;
        let ver = root
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        if let Ok(mut guard) = self.server_version.write() {
            *guard = ver.clone();
        }
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("Apache CouchDB {ver}")),
            detail: Some(if self.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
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
impl DocumentDriver for CouchDbDriver {
    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        let mut seen = HashSet::new();
        let mut dbs = Vec::new();
        let mut last_key: Option<String> = None;

        for page_idx in 0..MAX_ALL_DBS_PAGES {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }

            let (path, fetch_limit) = match last_key {
                None => (
                    format!("/_all_dbs?limit={ALL_DBS_PAGE_SIZE}"),
                    ALL_DBS_PAGE_SIZE,
                ),
                Some(ref prev) => {
                    // Request `ALL_DBS_PAGE_SIZE + 1` with inclusive `startkey` so we can
                    // exclude `prev` safely (even if `prev` was concurrently deleted) without
                    // losing any database between pages.
                    let startkey_json = serde_json::to_string(prev)?;
                    let encoded = percent_encode_query_component(&startkey_json);
                    let limit = ALL_DBS_PAGE_SIZE.saturating_add(1);
                    (format!("/_all_dbs?limit={limit}&startkey={encoded}"), limit)
                }
            };

            let resp = match self.send_json(HttpRequest::get(&path), &ctx.cancel).await {
                Ok(v) => v,
                Err(CairnError::NotFound(_)) | Err(CairnError::Unsupported(_)) if page_idx == 0 => {
                    // Legacy / minimal servers that only expose plain `GET /_all_dbs` without
                    // query parameters: fall back once on page 0.
                    let plain = self
                        .send_json(HttpRequest::get("/_all_dbs"), &ctx.cancel)
                        .await?;
                    let Some(arr) = plain.as_array() else {
                        return Err(CairnError::protocol(
                            "CouchDB /_all_dbs did not return a JSON array",
                        ));
                    };
                    for name in arr.iter().filter_map(Value::as_str) {
                        if seen.insert(name.to_string()) {
                            dbs.push(name.to_string());
                        }
                    }
                    break;
                }
                Err(err) => return Err(err),
            };

            let Some(arr) = resp.as_array() else {
                return Err(CairnError::protocol(
                    "CouchDB /_all_dbs did not return a JSON array",
                ));
            };

            let mut added = 0usize;
            let mut page_last: Option<String> = None;
            for name in arr.iter().filter_map(Value::as_str) {
                page_last = Some(name.to_string());
                if seen.insert(name.to_string()) {
                    dbs.push(name.to_string());
                    added = added.saturating_add(1);
                }
            }

            // Stop when the server returned a short page, ignored `limit` by returning more
            // entries than requested, or produced no new unseen database names.
            if arr.len() < fetch_limit || arr.len() > fetch_limit || added == 0 {
                break;
            }
            if page_last.is_none() || page_last == last_key {
                break;
            }
            last_key = page_last;
        }

        dbs.sort_by(|a, b| {
            let a_sys = a.starts_with('_');
            let b_sys = b.starts_with('_');
            a_sys.cmp(&b_sys).then_with(|| a.cmp(b))
        });
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let valid = validate_couchdb_db_name(database)?.to_string();
        let mut guard = self
            .active_database
            .write()
            .map_err(|_| CairnError::internal("couchdb active_database lock poisoned"))?;
        *guard = Some(valid);
        Ok(())
    }

    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        let dbs = self.list_databases(ctx).await?;
        if dbs.is_empty() {
            return Ok(Vec::new());
        }

        let mut collections = Vec::with_capacity(dbs.len());
        let mut offset = 0usize;
        while offset < dbs.len() {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let end = offset.saturating_add(DBS_INFO_CHUNK_SIZE).min(dbs.len());
            let chunk = &dbs[offset..end];
            let keys_payload: Vec<Value> = chunk.iter().cloned().map(Value::String).collect();
            let req = HttpRequest::post("/_dbs_info")
                .json_body(serde_json::json!({ "keys": keys_payload }).to_string());

            match self.send_json(req, &ctx.cancel).await {
                Ok(info_json) => {
                    let parsed = parse_couchdb_dbs_info(&info_json)?;
                    collections.extend(parsed);
                    offset = end;
                }
                Err(CairnError::NotFound(_)) | Err(CairnError::Unsupported(_)) => {
                    // Older CouchDB (< 2.2) lacks `/_dbs_info`: degrade gracefully for remaining
                    // DBs without swallowing auth, network, protocol, or cancellation errors.
                    for name in &dbs[offset..] {
                        collections.push(CollectionMeta {
                            database: name.clone(),
                            name: name.clone(),
                            estimated_document_count: None,
                        });
                    }
                    break;
                }
                Err(err) => return Err(err),
            }
        }

        collections.sort_by(|a, b| {
            let a_sys = a.name.starts_with('_');
            let b_sys = b.name.starts_with('_');
            a_sys.cmp(&b_sys).then_with(|| a.name.cmp(&b.name))
        });
        Ok(collections)
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let db = self.resolve_target_db(&spec.database, &spec.collection)?;
        let encoded_db = percent_encode_path_segment(&db);

        let op_cancel = ctx.cancel.child_token();
        let _guard = CouchRequestGuard::new(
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

        let use_all_docs = is_empty_couchdb_filter(&spec.filter_json)
            && spec
                .projection_json
                .as_deref()
                .map(str::trim)
                .is_none_or(|s| s.is_empty() || s == "{}")
            && spec
                .sort_json
                .as_deref()
                .map(str::trim)
                .is_none_or(|s| s.is_empty() || s == "{}" || s == "[]");

        if use_all_docs {
            let mut written: u64 = 0;
            let mut start_id: Option<String> = None;

            for _ in 0..MAX_MANGO_PAGES {
                if op_cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                let (page_limit, need_lookahead) = match spec.limit {
                    Some(lim) => {
                        let rem = lim.saturating_sub(written);
                        if rem == 0 {
                            break;
                        }
                        let page = rem.min(DEFAULT_COUCHDB_PAGE_SIZE);
                        (page, rem > page)
                    }
                    None => (DEFAULT_COUCHDB_PAGE_SIZE, true),
                };
                let fetch_limit = if need_lookahead {
                    page_limit.saturating_add(1)
                } else {
                    page_limit
                };

                let mut path =
                    format!("/{encoded_db}/_all_docs?include_docs=true&limit={fetch_limit}");
                if let Some(ref sid) = start_id {
                    let startkey_json = serde_json::to_string(sid)?;
                    path.push_str(&format!(
                        "&startkey={}&startkey_docid={}",
                        percent_encode_query_component(&startkey_json),
                        percent_encode_query_component(sid),
                    ));
                }

                let resp = self.send_json(HttpRequest::get(&path), &op_cancel).await?;
                let rows = resp
                    .get("rows")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);

                let page_limit_usize = usize::try_from(page_limit).unwrap_or(usize::MAX);
                let has_more = need_lookahead && rows.len() > page_limit_usize;
                let emit_len = if has_more {
                    page_limit_usize
                } else {
                    rows.len()
                };

                for row in &rows[..emit_len] {
                    if op_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if spec.limit.is_some_and(|lim| written >= lim) {
                        break;
                    }
                    if let Some(doc) = row.get("doc").filter(|d| d.is_object()) {
                        writer.push_json_line(&serde_json::to_string(doc)?)?;
                        written += 1;
                    }
                }

                if !has_more || spec.limit.is_some_and(|lim| written >= lim) {
                    break;
                }

                let next_id = rows
                    .get(page_limit_usize)
                    .and_then(|r| {
                        r.get("id")
                            .and_then(Value::as_str)
                            .or_else(|| r.get("key").and_then(Value::as_str))
                    })
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);

                if next_id.is_none() || next_id == start_id {
                    break;
                }
                start_id = next_id;
            }
        } else {
            let mut written: u64 = 0;
            let mut bookmark: Option<String> = None;

            for _ in 0..MAX_MANGO_PAGES {
                if op_cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                let page_limit = match spec.limit {
                    Some(lim) => {
                        let rem = lim.saturating_sub(written);
                        if rem == 0 {
                            break;
                        }
                        rem.min(DEFAULT_COUCHDB_PAGE_SIZE)
                    }
                    None => DEFAULT_COUCHDB_PAGE_SIZE,
                };

                let mango_body = build_couchdb_mango_body(&spec, page_limit, bookmark.as_deref())?;
                let req = HttpRequest::post(format!("/{encoded_db}/_find"))
                    .json_body(serde_json::to_string(&mango_body)?);
                let resp = self.send_json(req, &op_cancel).await?;

                let docs = resp
                    .get("docs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let batch_len = docs.len() as u64;
                for doc in docs {
                    if op_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    writer.push_json_line(&serde_json::to_string(&doc)?)?;
                    written += 1;
                }

                if batch_len == 0 || batch_len < page_limit {
                    break;
                }
                if spec.limit.is_some_and(|lim| written >= lim) {
                    break;
                }

                let next_bm = resp
                    .get("bookmark")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "nil")
                    .map(str::to_string);
                if next_bm.is_none() || next_bm == bookmark {
                    break;
                }
                bookmark = next_bm;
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
        database: &str,
        collection: &str,
        document_json: &str,
    ) -> CairnResult<String> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "CouchDB insert_document is blocked in read-only mode",
            ));
        }
        let db = self.resolve_target_db(database, collection)?;
        let encoded_db = percent_encode_path_segment(&db);

        let parsed: Value = serde_json::from_str(document_json.trim()).map_err(|e| {
            CairnError::invalid_input(format!("invalid CouchDB document JSON: {e}"))
        })?;
        let Some(obj) = parsed.as_object() else {
            return Err(CairnError::invalid_input(
                "CouchDB document must be a JSON object",
            ));
        };

        let explicit_id = match obj.get("_id") {
            Some(Value::String(s)) => {
                validate_couchdb_doc_id(s)?;
                Some(s.clone())
            }
            Some(Value::Null) | None => None,
            Some(_) => {
                return Err(CairnError::invalid_input(
                    "CouchDB document `_id` must be a string",
                ));
            }
        };

        let req = if let Some(ref id) = explicit_id {
            let encoded_id = encode_couchdb_doc_id_path(id)?;
            HttpRequest::put(format!("/{encoded_db}/{encoded_id}"))
                .json_body(serde_json::to_string(&parsed)?)
        } else {
            HttpRequest::post(format!("/{encoded_db}")).json_body(serde_json::to_string(&parsed)?)
        };

        let resp = self.send_json(req, &ctx.cancel).await?;
        let id = resp
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(explicit_id)
            .unwrap_or_default();
        Ok(id)
    }

    async fn replace_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "CouchDB replace_document is blocked in read-only mode",
            ));
        }
        let db = self.resolve_target_db(database, collection)?;
        let (doc_id, filter_rev) = extract_couchdb_id_and_rev(filter_json)?;
        let parsed: Value = serde_json::from_str(replacement_json.trim()).map_err(|e| {
            CairnError::invalid_input(format!("invalid CouchDB replacement JSON: {e}"))
        })?;
        let Value::Object(mut body_obj) = parsed else {
            return Err(CairnError::invalid_input(
                "CouchDB replacement document must be a JSON object",
            ));
        };

        let encoded_db = percent_encode_path_segment(&db);
        let encoded_id = encode_couchdb_doc_id_path(&doc_id)?;

        let rev_from_body = body_obj
            .get("_rev")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let effective_rev = match filter_rev.or(rev_from_body) {
            Some(r) => r,
            None => match self
                .head_document_rev(&encoded_db, &encoded_id, &ctx.cancel)
                .await?
            {
                Some(r) => r,
                None => return Ok(0),
            },
        };

        body_obj.insert("_id".to_string(), Value::String(doc_id));
        body_obj.insert("_rev".to_string(), Value::String(effective_rev));

        let req = HttpRequest::put(format!("/{encoded_db}/{encoded_id}"))
            .json_body(serde_json::to_string(&Value::Object(body_obj))?);
        let _ = self.send_json(req, &ctx.cancel).await?;
        Ok(1)
    }

    async fn delete_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "CouchDB delete_document is blocked in read-only mode",
            ));
        }
        let db = self.resolve_target_db(database, collection)?;
        let (doc_id, opt_rev) = extract_couchdb_id_and_rev(filter_json)?;
        let encoded_db = percent_encode_path_segment(&db);
        let encoded_id = encode_couchdb_doc_id_path(&doc_id)?;

        let rev = match opt_rev {
            Some(r) => r,
            None => match self
                .head_document_rev(&encoded_db, &encoded_id, &ctx.cancel)
                .await?
            {
                Some(r) => r,
                None => return Ok(0),
            },
        };

        let encoded_rev = percent_encode_query_component(&rev);
        let resp = self
            .send_raw(
                HttpRequest::delete(format!("/{encoded_db}/{encoded_id}?rev={encoded_rev}")),
                &ctx.cancel,
            )
            .await?;
        if resp.status == 404 {
            return Ok(0);
        }
        if !resp.is_success() {
            return Err(map_couchdb_http_error(
                resp.status,
                &resp.body_string_lossy(),
            ));
        }
        Ok(1)
    }

    async fn insert_documents_batch(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "CouchDB _bulk_docs insert is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }
        let db = self.resolve_target_db(database, collection)?;
        let encoded_db = percent_encode_path_segment(&db);

        let mut parsed_docs = Vec::with_capacity(documents_json.len());
        for (idx, raw) in documents_json.iter().enumerate() {
            let val: Value = serde_json::from_str(raw.trim()).map_err(|e| {
                CairnError::invalid_input(format!("invalid JSON at batch document {idx}: {e}"))
            })?;
            if !val.is_object() {
                return Err(CairnError::invalid_input(format!(
                    "batch document {idx} must be a JSON object"
                )));
            }
            parsed_docs.push(val);
        }

        let mut inserted = 0u64;
        for chunk in parsed_docs.chunks(BULK_DOCS_CHUNK_SIZE) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut body = Map::new();
            body.insert("docs".to_string(), Value::Array(chunk.to_vec()));
            let req = HttpRequest::post(format!("/{encoded_db}/_bulk_docs"))
                .json_body(serde_json::to_string(&Value::Object(body))?);
            let resp = self.send_json(req, &ctx.cancel).await?;

            if let Some(items) = resp.as_array() {
                for item in items {
                    if let Some(err) = item.get("error").and_then(Value::as_str) {
                        let reason = item
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("bulk item error");
                        return Err(CairnError::protocol(format!(
                            "CouchDB _bulk_docs failed ({err}): {reason}"
                        )));
                    }
                    if item.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                        inserted += 1;
                    }
                }
            } else {
                inserted = inserted.saturating_add(chunk.len() as u64);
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

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        let resp = self
            .send_json(HttpRequest::get("/_active_tasks"), &ctx.cancel)
            .await?;
        Ok(parse_couchdb_active_tasks(&resp))
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        let stats = self
            .send_json(HttpRequest::get("/_node/_local/_stats"), &ctx.cancel)
            .await?;
        let db_count = match self.list_databases(ctx).await {
            Ok(v) => Some(v.len()),
            Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
            Err(_) => None,
        };
        let ver = self
            .server_version
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "unknown".to_string());
        Ok(build_couchdb_metrics_snapshot(&ver, &stats, db_count))
    }
}
