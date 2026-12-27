//! Pure-Rust Google Cloud Firestore REST API v1 driver (`DocumentDriver`) backed by
//! `cairn_core::http_client` (`rustls`, zero OpenSSL, zero gRPC/SDK bloat).
//!
//! Capabilities & safety guarantees:
//! - Real Firestore REST API v1 (`https://firestore.googleapis.com/v1/projects/{project}/databases/{db}/documents`)
//!   plus full local Firestore Emulator support (`http://127.0.0.1:8080/v1/...`) without requiring auth on loopback.
//! - Dual authentication:
//!   1. **GCP Application Default Credentials (ADC)** (`load_gcp_adc` + `exchange_gcp_oauth_token`
//!      with `datastore` / `cloud-platform` scopes and automatic `CloudTokenCache` TTL caching).
//!   2. **Explicit OAuth2 Bearer Token** (`CredentialKind::ApiToken`).
//!   3. **Local Emulator** (no auth required for loopback emulator endpoints).
//! - Lossless Firestore `Value` <-> Extended JSON codec (`stringValue`, `integerValue` -> `$numberLong`
//!   for big ints, `doubleValue`, `booleanValue`, `nullValue`, `timestampValue` -> `$date`,
//!   `bytesValue`, `geoPointValue`, `referenceValue`, `arrayValue`, `mapValue`).
//! - Paginated `:listCollectionIds`, `:runQuery` with `StructuredQuery` + `GET .../documents/{collection}`
//!   pagination fallback, spilling Extended JSON into `0600` `NdjsonPageHandle` with `CancellationToken`.
//! - Strictly enforces `read_only` mode, `PreExecutionPolicy`, Air-Gap checks (allowing loopback
//!   emulators while blocking external cloud hosts), and `Redactor` on all error paths.

pub mod codec;

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::cloud_auth::{
    enforce_air_gap_policy, exchange_gcp_oauth_token, is_loopback_url, load_gcp_adc,
    parse_gcp_adc_json, CloudAuthMode, CloudTokenCache, GcpAdcCredentials,
    GCP_CLOUD_PLATFORM_SCOPE,
};
use cairn_core::http_client::{
    percent_encode_path_segment, percent_encode_query_component, HttpClient, HttpClientConfig,
    HttpRequest, HttpResponse, HttpScheme, DEFAULT_HTTP_CONNECT_TIMEOUT, DEFAULT_HTTP_IO_TIMEOUT,
};
use cairn_core::tls::{ensure_rustls_ring_provider, TlsConfig};
use cairn_core::{
    default_spill_dir, now_epoch_ms, CairnError, CairnResult, CollectionMeta, ConnectionConfig,
    CredentialKind, CredentialProvider, DataSourceDriver, DefaultSafetyPolicy, DocumentDriver,
    DocumentExecutionOutcome, DocumentOpKind, DocumentQuerySpec, EngineId, ExecutionContext,
    ExecutionIntent, HealthStatus, NdjsonPageWriter, Paradigm, PolicyDecision, PreExecutionPolicy,
    Redactor, SecretString, ServerMetricItem, ServerMetricsSnapshot,
};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::http_util::{error_body_preview, upgrade_to_https_if_requested};

pub use codec::{
    build_firestore_structured_query, compile_firestore_structured_query,
    ext_json_to_firestore_fields, ext_json_to_firestore_value, extract_firestore_doc_id,
    firestore_document_to_ext_json, firestore_value_to_ext_json,
    validate_firestore_collection_path, validate_firestore_segment, CompiledFirestoreQuery,
    FIRESTORE_USER_FIELDS_KEY, MAX_JS_SAFE_INT, MIN_JS_SAFE_INT,
};

/// Default production Google Cloud Firestore REST API v1 origin.
pub const DEFAULT_FIRESTORE_ENDPOINT: &str = "https://firestore.googleapis.com";

/// Default Firestore database ID.
pub const DEFAULT_FIRESTORE_DATABASE: &str = "(default)";

/// Official Google Cloud Datastore / Firestore OAuth 2.0 scope.
pub const GCP_DATASTORE_SCOPE: &str = "https://www.googleapis.com/auth/datastore";

/// Default page size for Firestore collection and document listing calls.
pub const DEFAULT_FIRESTORE_PAGE_SIZE: u64 = 100;

/// Maximum page size allowed per Firestore REST listing call.
pub const MAX_FIRESTORE_PAGE_SIZE: u64 = 1_000;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const MAX_PAGINATION_PAGES: usize = 500;
const GCP_TOKEN_CACHE_KEY: &str = "firestore_gcp_access_token";

/// Authentication scheme for Google Cloud Firestore REST API v1.
#[derive(Clone, Default)]
pub enum FirestoreAuth {
    /// Local Firestore Emulator on loopback (no OAuth token required).
    #[default]
    Emulator,
    /// Explicit OAuth 2.0 Bearer access token (`CredentialKind::ApiToken`).
    BearerToken(SecretString),
    /// GCP Application Default Credentials (`authorized_user` or `service_account`),
    /// exchanged via `cairn_core::cloud_auth::exchange_gcp_oauth_token` and cached in `CloudTokenCache`.
    GcpAdc {
        credentials: GcpAdcCredentials,
        /// Optional OAuth token URI override (e.g. local mock server for tests).
        token_uri_override: Option<String>,
        /// OAuth scopes; defaults to `[GCP_DATASTORE_SCOPE, GCP_CLOUD_PLATFORM_SCOPE]`.
        scopes: Vec<String>,
    },
}

impl FirestoreAuth {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::Emulator => "emulator",
            Self::BearerToken(_) => "bearer-token",
            Self::GcpAdc { .. } => "gcp-adc",
        }
    }

    fn has_credentials(&self) -> bool {
        !matches!(self, Self::Emulator)
    }
}

impl fmt::Debug for FirestoreAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Emulator => f.write_str("FirestoreAuth::Emulator"),
            Self::BearerToken(_) => f.write_str("FirestoreAuth::BearerToken([REDACTED])"),
            Self::GcpAdc {
                credentials,
                token_uri_override,
                scopes,
            } => f
                .debug_struct("FirestoreAuth::GcpAdc")
                .field("credentials", credentials)
                .field(
                    "token_uri_override",
                    &token_uri_override.as_deref().map(Redactor::redact),
                )
                .field("scopes", scopes)
                .finish(),
        }
    }
}

/// Resolve `FirestoreAuth` from a `ConnectionConfig` and `CredentialProvider`.
///
/// Resolution order:
/// 1. Explicit `CredentialKind::ApiToken` -> `FirestoreAuth::BearerToken`.
/// 2. Explicit `CredentialKind::GcpServiceAccountJson` (or `CloudCredential`) -> `FirestoreAuth::GcpAdc`.
/// 3. `CloudAuthMode::GcpAdc` -> `load_gcp_adc(None)` -> `FirestoreAuth::GcpAdc`.
/// 4. Loopback emulator endpoint (`localhost` / `127.0.0.1` / `[::1]`) -> `FirestoreAuth::Emulator`.
pub async fn resolve_firestore_auth(
    config: &ConnectionConfig,
    creds: &dyn CredentialProvider,
) -> CairnResult<FirestoreAuth> {
    if let Some(tok) = creds
        .resolve_secret(config.profile_id, CredentialKind::ApiToken)
        .await?
        .filter(|s| !s.is_empty())
    {
        return Ok(FirestoreAuth::BearerToken(tok));
    }

    if let Some(sa_json) = creds
        .resolve_secret(config.profile_id, CredentialKind::GcpServiceAccountJson)
        .await?
        .filter(|s| !s.is_empty())
    {
        let parsed = parse_gcp_adc_json(sa_json.expose())?;
        return Ok(FirestoreAuth::GcpAdc {
            credentials: parsed,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        });
    }

    if let Some(cloud_cred) = creds
        .resolve_secret(config.profile_id, CredentialKind::CloudCredential)
        .await?
        .filter(|s| !s.is_empty())
    {
        let parsed = parse_gcp_adc_json(cloud_cred.expose())?;
        return Ok(FirestoreAuth::GcpAdc {
            credentials: parsed,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        });
    }

    let mode = config
        .cloud_auth
        .as_ref()
        .map(|c| c.auth_mode)
        .unwrap_or(CloudAuthMode::None);
    if mode == CloudAuthMode::GcpAdc {
        let adc = load_gcp_adc(None)?;
        return Ok(FirestoreAuth::GcpAdc {
            credentials: adc,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        });
    }

    if let Some(host) = config.host.as_deref() {
        if is_loopback_url(host) {
            return Ok(FirestoreAuth::Emulator);
        }
    }

    Err(CairnError::auth_failed(
        "missing Firestore credentials (configure GCP ADC, `gcp_service_account_json`, `api_token`, or a loopback emulator host)",
    ))
}

/// Connection configuration for Google Cloud Firestore (production cloud or local Emulator).
#[derive(Clone)]
pub struct FirestoreConnectOptions {
    /// GCP project ID (e.g. `"my-gcp-project"` or `"demo-local"` for Emulator).
    pub project_id: String,
    /// Firestore database ID (defaults to `"(default)"` when empty).
    pub database_id: String,
    /// Optional custom endpoint URL for local Firestore Emulator (e.g. `"http://127.0.0.1:8080"`).
    /// When `None`, connects to `https://firestore.googleapis.com`.
    pub endpoint_url: Option<String>,
    /// Authentication mode (GCP ADC, OAuth2 Bearer token, or local Emulator).
    pub auth: FirestoreAuth,
    /// Optional SSH tunnel local loopback address (preserves real remote TLS SNI).
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    /// Air-Gapped offline mode: blocks external GCP endpoints while permitting loopback emulators.
    pub air_gapped: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for FirestoreConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FirestoreConnectOptions")
            .field("project_id", &self.project_id)
            .field("database_id", &self.database_id)
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("auth", &self.auth)
            .field("tunnel_local_addr", &self.tunnel_local_addr)
            .field("tls", &self.tls)
            .field("read_only", &self.read_only)
            .field("air_gapped", &self.air_gapped)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .field("spill_dir", &self.spill_dir)
            .finish()
    }
}

/// Structured mutation applied by [`FirestoreDriver::apply_document_mutations`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirestoreDocumentMutation {
    /// Create a document (`POST .../documents/{collection}[?documentId=...]`).
    Create {
        document_id: Option<String>,
        document_json: String,
    },
    /// Patch / update a document (`PATCH .../documents/{collection}/{docId}`).
    Patch {
        document_id: String,
        document_json: String,
    },
    /// Delete a document (`DELETE .../documents/{collection}/{docId}`).
    Delete { document_id: String },
}

/// Outcome summary returned by [`FirestoreDriver::apply_document_mutations`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FirestoreMutationSummary {
    pub created: u64,
    pub patched: u64,
    pub deleted: u64,
}

struct FirestoreRequestGuard {
    request_id: Uuid,
    active: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl FirestoreRequestGuard {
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

impl Drop for FirestoreRequestGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async Google Cloud Firestore REST API v1 driver implementing
/// `DataSourceDriver` and `DocumentDriver`.
pub struct FirestoreDriver {
    opts: FirestoreConnectOptions,
    effective_endpoint_url: String,
    client: HttpClient,
    base_path: String,
    project_id: String,
    active_database: RwLock<String>,
    token_cache: CloudTokenCache,
    policy: Arc<dyn PreExecutionPolicy>,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    disconnected: AtomicBool,
}

impl FirestoreDriver {
    /// Connect to Google Cloud Firestore (or local Firestore Emulator) using `DefaultSafetyPolicy`
    /// and verify connectivity via `:listCollectionIds`.
    pub async fn connect(opts: FirestoreConnectOptions) -> CairnResult<Self> {
        Self::connect_with_policy(opts, Arc::new(DefaultSafetyPolicy::new())).await
    }

    /// Connect to Google Cloud Firestore with a custom `PreExecutionPolicy` DI hook.
    pub async fn connect_with_policy(
        opts: FirestoreConnectOptions,
        policy: Arc<dyn PreExecutionPolicy>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let project_id = validate_firestore_segment("project_id", &opts.project_id)?.to_string();
        let db_raw = opts.database_id.trim();
        let database_id = if db_raw.is_empty() {
            DEFAULT_FIRESTORE_DATABASE.to_string()
        } else {
            validate_firestore_segment("database_id", db_raw)?.to_string()
        };

        let effective_endpoint_url = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_FIRESTORE_ENDPOINT)
            .to_string();

        enforce_air_gap_policy(opts.air_gapped, &effective_endpoint_url)?;

        let (client, base_path) = build_firestore_client(&opts, &effective_endpoint_url)?;
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);

        let driver = Self {
            opts,
            effective_endpoint_url,
            client,
            base_path,
            project_id,
            active_database: RwLock::new(database_id),
            token_cache: CloudTokenCache::new(),
            policy,
            spill_dir,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            disconnected: AtomicBool::new(false),
        };

        // Verify connectivity & auth with minimal 1-item `:listCollectionIds` probe.
        let cancel = CancellationToken::new();
        let db = driver.active_database()?;
        let path = format!("{}:listCollectionIds", driver.documents_root_path(&db));
        let body = serde_json::to_vec(&serde_json::json!({ "pageSize": 1 }))?;
        let _ = driver
            .send_firestore_request("POST", &path, body, &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.opts.read_only
    }

    pub fn is_air_gapped(&self) -> bool {
        self.opts.air_gapped
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn active_database(&self) -> CairnResult<String> {
        self.active_database
            .read()
            .map(|g| g.clone())
            .map_err(|_| CairnError::internal("firestore active_database lock poisoned"))
    }

    /// Execute a Firestore query (`:runQuery` with fallback to paginated `GET .../documents/{coll}`)
    /// and spill decoded Extended JSON documents into `NdjsonPageHandle`.
    pub async fn find_stream(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        self.execute_find(ctx, spec).await
    }

    /// Execute a paginated `GET .../documents/{collection}` scan and spill decoded Extended JSON
    /// documents into `NdjsonPageHandle`.
    pub async fn list_documents_paginated(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        limit: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let db = self.resolve_database(database)?;
        let coll_segments = validate_firestore_collection_path(collection)?;
        self.enforce_policy(ctx, &db, collection.trim(), DocumentOpKind::Find, false)
            .await?;

        let op_cancel = ctx.cancel.child_token();
        let _guard = FirestoreRequestGuard::new(
            ctx.request_id,
            op_cancel.clone(),
            Arc::clone(&self.active_requests),
        );

        let started = Instant::now();
        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        if limit == Some(0) {
            let handle = writer.finish()?;
            return Ok(DocumentExecutionOutcome {
                handle,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            });
        }

        self.spill_list_documents(&db, &coll_segments, limit, &mut writer, &op_cancel)
            .await?;

        let handle = writer.finish()?;
        Ok(DocumentExecutionOutcome {
            handle,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// Apply a sequence of typed document mutations (`Create`, `Patch`, `Delete`) against a
    /// Firestore collection, strictly enforcing `read_only` mode and `PreExecutionPolicy`.
    pub async fn apply_document_mutations(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        mutations: &[FirestoreDocumentMutation],
    ) -> CairnResult<FirestoreMutationSummary> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Firestore document mutations are blocked in read-only mode",
            ));
        }

        let db = self.resolve_database(database)?;
        let coll_segments = validate_firestore_collection_path(collection)?;
        let coll_display = coll_segments.join("/");

        if mutations.is_empty() {
            return Ok(FirestoreMutationSummary::default());
        }

        for mutation in mutations {
            let op_kind = match mutation {
                FirestoreDocumentMutation::Create { .. } => DocumentOpKind::Insert,
                FirestoreDocumentMutation::Patch { .. } => DocumentOpKind::ReplaceOne,
                FirestoreDocumentMutation::Delete { .. } => DocumentOpKind::DeleteOne,
            };
            self.enforce_policy(ctx, &db, &coll_display, op_kind, false)
                .await?;
        }

        let mut summary = FirestoreMutationSummary::default();
        for mutation in mutations {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            match mutation {
                FirestoreDocumentMutation::Create {
                    document_id,
                    document_json,
                } => {
                    let doc_obj = parse_firestore_document_object(document_json)?;
                    let (embedded_id, fields) = ext_json_to_firestore_fields(&doc_obj)?;
                    let effective_id = document_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or(embedded_id);
                    let _ = self
                        .create_document_raw(
                            &db,
                            &coll_segments,
                            effective_id.as_deref(),
                            fields,
                            &ctx.cancel,
                        )
                        .await?;
                    summary.created = summary.created.saturating_add(1);
                }
                FirestoreDocumentMutation::Patch {
                    document_id,
                    document_json,
                } => {
                    let valid_id = validate_firestore_segment("document id", document_id)?;
                    let doc_obj = parse_firestore_document_object(document_json)?;
                    self.validate_replacement_identity(&db, &coll_segments, valid_id, &doc_obj)?;
                    let (_, fields) = ext_json_to_firestore_fields(&doc_obj)?;
                    let _ = self
                        .patch_document_raw(&db, &coll_segments, valid_id, fields, &ctx.cancel)
                        .await?;
                    summary.patched = summary.patched.saturating_add(1);
                }
                FirestoreDocumentMutation::Delete { document_id } => {
                    let valid_id = validate_firestore_segment("document id", document_id)?;
                    let deleted = self
                        .delete_document_raw(&db, &coll_segments, valid_id, &ctx.cancel)
                        .await?;
                    summary.deleted = summary.deleted.saturating_add(deleted);
                }
            }
        }

        Ok(summary)
    }

    fn documents_root_path(&self, db: &str) -> String {
        let enc_proj = percent_encode_path_segment(&self.project_id);
        let enc_db = percent_encode_path_segment(db);
        format!("/v1/projects/{enc_proj}/databases/{enc_db}/documents")
    }

    fn collection_url_path(&self, db: &str, coll_segments: &[String]) -> String {
        let mut path = self.documents_root_path(db);
        for seg in coll_segments {
            path.push('/');
            path.push_str(&percent_encode_path_segment(seg));
        }
        path
    }

    fn parent_documents_path(&self, db: &str, coll_segments: &[String]) -> String {
        let mut path = self.documents_root_path(db);
        if coll_segments.len() > 1 {
            for seg in &coll_segments[..coll_segments.len() - 1] {
                path.push('/');
                path.push_str(&percent_encode_path_segment(seg));
            }
        }
        path
    }

    fn expected_document_resource_name(
        &self,
        db: &str,
        coll_segments: &[String],
        doc_id: &str,
    ) -> String {
        format!(
            "projects/{}/databases/{}/documents/{}/{}",
            self.project_id,
            db,
            coll_segments.join("/"),
            doc_id
        )
    }

    /// Validate document identity in a replace/delete filter (`_id`, `id`, `_name`) so that
    /// conflicting IDs or cross-collection/cross-database `_name` paths are rejected before writes.
    fn validate_filter_identity(
        &self,
        db: &str,
        coll_segments: &[String],
        filter_obj: &Map<String, Value>,
    ) -> CairnResult<String> {
        let doc_id = extract_firestore_doc_id(filter_obj)?;

        if let (Some(uid_val), Some(id_val)) = (filter_obj.get("_id"), filter_obj.get("id")) {
            if !uid_val.is_null() && !id_val.is_null() {
                let uid_str = uid_val.as_str().map(str::trim).ok_or_else(|| {
                    CairnError::invalid_input("Firestore filter `_id` must be a string")
                })?;
                let id_str = id_val.as_str().map(str::trim).ok_or_else(|| {
                    CairnError::invalid_input("Firestore filter `id` must be a string")
                })?;
                if uid_str != id_str {
                    return Err(CairnError::invalid_input(
                        "Firestore filter specifies conflicting `_id` and `id` values",
                    ));
                }
            }
        }

        if let Some(raw_name) = filter_obj.get("_name") {
            if !raw_name.is_null() {
                let name_str = raw_name.as_str().map(str::trim).ok_or_else(|| {
                    CairnError::invalid_input("Firestore filter `_name` must be a string")
                })?;
                let expected = self.expected_document_resource_name(db, coll_segments, &doc_id);
                if name_str != expected {
                    return Err(CairnError::invalid_input(format!(
                        "Firestore filter `_name` does not match target document path `{expected}`"
                    )));
                }
            }
        }

        Ok(doc_id)
    }

    /// Validate that replacement JSON does not attempt to mutate `_id` or `_name` to a different
    /// document or collection path (which could silently upsert a duplicate document).
    fn validate_replacement_identity(
        &self,
        db: &str,
        coll_segments: &[String],
        target_doc_id: &str,
        doc_obj: &Map<String, Value>,
    ) -> CairnResult<()> {
        if let Some(raw_id) = doc_obj.get("_id") {
            if !raw_id.is_null() {
                let id_str = raw_id.as_str().map(str::trim).ok_or_else(|| {
                    CairnError::invalid_input("Firestore replace_document `_id` must be a string")
                })?;
                if id_str != target_doc_id {
                    return Err(CairnError::invalid_input(
                        "Firestore replace_document cannot mutate document `_id`",
                    ));
                }
            }
        }

        if let Some(raw_name) = doc_obj.get("_name") {
            if !raw_name.is_null() {
                let name_str = raw_name.as_str().map(str::trim).ok_or_else(|| {
                    CairnError::invalid_input("Firestore replace_document `_name` must be a string")
                })?;
                let expected =
                    self.expected_document_resource_name(db, coll_segments, target_doc_id);
                if name_str != expected {
                    return Err(CairnError::invalid_input(format!(
                        "Firestore replace_document `_name` does not match target document path `{expected}`"
                    )));
                }
            }
        }

        Ok(())
    }

    fn resolve_database(&self, requested: &str) -> CairnResult<String> {
        let trimmed = requested.trim();
        if !trimmed.is_empty() {
            return Ok(validate_firestore_segment("database_id", trimmed)?.to_string());
        }
        self.active_database()
    }

    async fn enforce_policy(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        operation: DocumentOpKind,
        empty_filter: bool,
    ) -> CairnResult<()> {
        let mut effective_ctx = ctx.clone();
        effective_ctx.read_only = effective_ctx.read_only || self.opts.read_only;

        let intent = ExecutionIntent::DocumentOperation {
            context: effective_ctx,
            engine: EngineId::Firestore,
            database: database.to_string(),
            collection: collection.to_string(),
            operation,
            empty_filter,
        };

        match self.policy.evaluate(&intent).await? {
            PolicyDecision::Allow => Ok(()),
            PolicyDecision::Deny { reason } => {
                if self.opts.read_only || ctx.read_only {
                    Err(CairnError::read_only_violation(reason))
                } else {
                    Err(CairnError::policy_denied(reason))
                }
            }
            PolicyDecision::RequireConfirmation { reason } => {
                Err(CairnError::confirmation_required(reason))
            }
        }
    }

    async fn resolve_authorization_header(
        &self,
        cancel: &CancellationToken,
    ) -> CairnResult<Option<String>> {
        match &self.opts.auth {
            FirestoreAuth::Emulator => Ok(None),
            FirestoreAuth::BearerToken(token) => {
                let raw = token.expose().trim();
                if raw.is_empty() {
                    return Err(CairnError::invalid_input(
                        "Firestore Bearer token cannot be empty",
                    ));
                }
                if raw.starts_with("Bearer ") {
                    Ok(Some(raw.to_string()))
                } else {
                    Ok(Some(format!("Bearer {raw}")))
                }
            }
            FirestoreAuth::GcpAdc {
                credentials,
                token_uri_override,
                scopes,
            } => {
                if let Some(cached) = self.token_cache.get_valid(GCP_TOKEN_CACHE_KEY) {
                    return Ok(Some(format!("Bearer {}", cached.expose())));
                }
                let scope_refs: Vec<&str> = if scopes.is_empty() {
                    vec![GCP_DATASTORE_SCOPE, GCP_CLOUD_PLATFORM_SCOPE]
                } else {
                    scopes.iter().map(String::as_str).collect()
                };
                let exchanged = exchange_gcp_oauth_token(
                    credentials,
                    &scope_refs,
                    token_uri_override.as_deref(),
                    self.opts.air_gapped,
                    cancel,
                )
                .await?;
                self.token_cache.insert(
                    GCP_TOKEN_CACHE_KEY,
                    exchanged.token.clone(),
                    exchanged.expires_at_epoch_secs,
                );
                Ok(Some(format!("Bearer {}", exchanged.token.expose())))
            }
        }
    }

    fn uses_cached_gcp_token(&self) -> bool {
        matches!(self.opts.auth, FirestoreAuth::GcpAdc { .. })
    }

    async fn send_firestore_request(
        &self,
        method: &str,
        relative_path_and_query: &str,
        body: Vec<u8>,
        cancel: &CancellationToken,
    ) -> CairnResult<HttpResponse> {
        if self.disconnected.load(Ordering::SeqCst) {
            return Err(CairnError::network("Firestore driver is disconnected"));
        }
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        enforce_air_gap_policy(self.opts.air_gapped, &self.effective_endpoint_url)?;

        let path = if self.base_path.is_empty() {
            relative_path_and_query.to_string()
        } else {
            format!("{}{}", self.base_path, relative_path_and_query)
        };

        let can_retry_auth = self.uses_cached_gcp_token();
        let mut body_opt = Some(body);
        for attempt in 0..2 {
            let auth_header = self.resolve_authorization_header(cancel).await?;
            let mut req =
                HttpRequest::new(method, path.clone()).header("Accept", "application/json");
            if let Some(auth) = auth_header {
                req = req.header("Authorization", auth);
            }
            let req_body = if attempt == 0 && can_retry_auth {
                body_opt.clone().unwrap_or_default()
            } else {
                body_opt.take().unwrap_or_default()
            };
            if !req_body.is_empty() || matches!(method, "POST" | "PATCH" | "PUT") {
                req = req.header("Content-Type", "application/json");
            }
            req = req.body(req_body);

            let resp = self.client.send(&req, cancel).await?;
            if resp.status == 401 && attempt == 0 && can_retry_auth {
                // Evict stale/revoked cached GCP OAuth token and retry once with a fresh exchange.
                self.token_cache.invalidate(GCP_TOKEN_CACHE_KEY);
                continue;
            }
            if !resp.is_success() {
                return Err(map_firestore_http_error(
                    resp.status,
                    &resp.body_string_lossy(),
                ));
            }
            return Ok(resp);
        }

        Err(CairnError::auth_failed(
            "Firestore authentication failed after refreshing token",
        ))
    }

    async fn list_collection_ids_for_db(
        &self,
        db: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<CollectionMeta>> {
        let path = format!("{}:listCollectionIds", self.documents_root_path(db));
        let mut collections = Vec::new();
        let mut page_token: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut body = Map::new();
            body.insert(
                "pageSize".to_string(),
                Value::Number(DEFAULT_FIRESTORE_PAGE_SIZE.into()),
            );
            if let Some(ref tok) = page_token {
                body.insert("pageToken".to_string(), Value::String(tok.clone()));
            }
            let payload = serde_json::to_vec(&Value::Object(body))?;
            let resp = self
                .send_firestore_request("POST", &path, payload, cancel)
                .await?;
            let parsed: Value = if resp.body.is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_slice(&resp.body).map_err(|e| {
                    CairnError::protocol(format!(
                        "Firestore returned invalid `:listCollectionIds` JSON: {e}"
                    ))
                })?
            };

            if let Some(arr) = parsed.get("collectionIds").and_then(Value::as_array) {
                for id in arr.iter().filter_map(Value::as_str) {
                    if !id.is_empty() {
                        collections.push(CollectionMeta {
                            database: db.to_string(),
                            name: id.to_string(),
                            estimated_document_count: None,
                        });
                    }
                }
            }

            match parsed
                .get("nextPageToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(next) if page_token.as_deref() != Some(next) => {
                    page_token = Some(next.to_string());
                }
                _ => break,
            }
        }

        collections.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(collections)
    }

    async fn spill_list_documents(
        &self,
        db: &str,
        coll_segments: &[String],
        limit: Option<u64>,
        writer: &mut NdjsonPageWriter,
        cancel: &CancellationToken,
    ) -> CairnResult<u64> {
        let base_coll_path = self.collection_url_path(db, coll_segments);
        let mut written = 0u64;
        let mut page_token: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            if limit.is_some_and(|lim| written >= lim) {
                break;
            }
            let page_size = match limit {
                Some(lim) => lim
                    .saturating_sub(written)
                    .clamp(1, MAX_FIRESTORE_PAGE_SIZE),
                None => DEFAULT_FIRESTORE_PAGE_SIZE,
            };

            let mut path_and_query = format!("{base_coll_path}?pageSize={page_size}");
            if let Some(ref tok) = page_token {
                path_and_query.push_str("&pageToken=");
                path_and_query.push_str(&percent_encode_query_component(tok));
            }

            let resp = self
                .send_firestore_request("GET", &path_and_query, Vec::new(), cancel)
                .await?;
            let parsed: Value = if resp.body.is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_slice(&resp.body).map_err(|e| {
                    CairnError::protocol(format!(
                        "Firestore returned invalid list-documents JSON: {e}"
                    ))
                })?
            };

            if let Some(docs) = parsed.get("documents").and_then(Value::as_array) {
                for doc in docs {
                    if cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if let Some(lim) = limit {
                        if written >= lim {
                            break;
                        }
                    }
                    let decoded = firestore_document_to_ext_json(doc)?;
                    writer.push_json_line(&serde_json::to_string(&decoded)?)?;
                    written = written.saturating_add(1);
                }
            }

            if limit.is_some_and(|lim| written >= lim) {
                break;
            }

            match parsed
                .get("nextPageToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(next) if page_token.as_deref() != Some(next) => {
                    page_token = Some(next.to_string());
                }
                _ => break,
            }
        }

        Ok(written)
    }

    async fn create_document_raw(
        &self,
        db: &str,
        coll_segments: &[String],
        document_id: Option<&str>,
        fields: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> CairnResult<String> {
        let mut path = self.collection_url_path(db, coll_segments);
        if let Some(doc_id) = document_id {
            let valid = validate_firestore_segment("document id", doc_id)?;
            path.push_str("?documentId=");
            path.push_str(&percent_encode_query_component(valid));
        }

        let payload = serde_json::to_vec(&serde_json::json!({
            "fields": Value::Object(fields),
        }))?;
        let resp = self
            .send_firestore_request("POST", &path, payload, cancel)
            .await?;

        if resp.body.is_empty() {
            return Ok(document_id.unwrap_or("created").to_string());
        }
        let parsed: Value = serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("Firestore returned invalid create JSON: {e}"))
        })?;
        if let Some(name) = parsed.get("name").and_then(Value::as_str) {
            if let Some(last) = name.rsplit('/').next().filter(|s| !s.is_empty()) {
                return Ok(last.to_string());
            }
        }
        Ok(document_id.unwrap_or("created").to_string())
    }

    async fn patch_document_raw(
        &self,
        db: &str,
        coll_segments: &[String],
        doc_id: &str,
        fields: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> CairnResult<Value> {
        let path = format!(
            "{}/{}",
            self.collection_url_path(db, coll_segments),
            percent_encode_path_segment(doc_id)
        );
        let payload = serde_json::to_vec(&serde_json::json!({
            "fields": Value::Object(fields),
        }))?;
        let resp = self
            .send_firestore_request("PATCH", &path, payload, cancel)
            .await?;
        if resp.body.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("Firestore returned invalid patch JSON: {e}"))
        })
    }

    async fn delete_document_raw(
        &self,
        db: &str,
        coll_segments: &[String],
        doc_id: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<u64> {
        let path = format!(
            "{}/{}",
            self.collection_url_path(db, coll_segments),
            percent_encode_path_segment(doc_id)
        );
        match self
            .send_firestore_request("DELETE", &path, Vec::new(), cancel)
            .await
        {
            Ok(_) => Ok(1),
            Err(CairnError::NotFound(_)) => Ok(0),
            Err(err) => Err(err),
        }
    }
}

fn parse_firestore_document_object(raw_json: &str) -> CairnResult<Map<String, Value>> {
    let parsed: Value = serde_json::from_str(raw_json)
        .map_err(|e| CairnError::invalid_input(format!("invalid Firestore document JSON: {e}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(CairnError::invalid_input(
            "Firestore document payload must be a JSON object",
        )),
    }
}

fn build_firestore_client(
    opts: &FirestoreConnectOptions,
    effective_url: &str,
) -> CairnResult<(HttpClient, String)> {
    let (mut http_cfg, base_path) = HttpClientConfig::from_url(effective_url)?;
    upgrade_to_https_if_requested(&mut http_cfg, effective_url, opts.tls.enabled);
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

    // Security guardrail: never transmit GCP OAuth2 Bearer tokens over plaintext HTTP to
    // non-loopback hosts. Loopback emulators (`127.0.0.1`, `localhost`, `[::1]`) are allowed.
    if matches!(http_cfg.scheme, HttpScheme::Http)
        && !http_cfg.is_loopback_host()
        && opts.auth.has_credentials()
    {
        return Err(CairnError::tls(
            "refusing to transmit Google Cloud Firestore credentials over plaintext HTTP to a \
             non-loopback host; enable HTTPS/TLS",
        ));
    }

    let client = HttpClient::new(http_cfg)?;
    Ok((client, base_path))
}

fn map_firestore_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let err_obj = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .or(parsed.as_ref());
    let rpc_status = err_obj
        .and_then(|v| v.get("status").and_then(Value::as_str))
        .unwrap_or("");
    let message = err_obj
        .and_then(|v| v.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| error_body_preview(body));

    let raw_msg = if rpc_status.is_empty() {
        format!("Firestore HTTP {status}: {message}")
    } else {
        format!("Firestore {rpc_status} (HTTP {status}): {message}")
    };
    let redacted = Redactor::redact(&raw_msg);

    if status == 401
        || status == 403
        || rpc_status.eq_ignore_ascii_case("UNAUTHENTICATED")
        || rpc_status.eq_ignore_ascii_case("PERMISSION_DENIED")
    {
        CairnError::auth_failed(redacted)
    } else if status == 404 || rpc_status.eq_ignore_ascii_case("NOT_FOUND") {
        CairnError::not_found(redacted)
    } else if status == 400 || rpc_status.eq_ignore_ascii_case("INVALID_ARGUMENT") {
        CairnError::invalid_input(redacted)
    } else if status == 501 || rpc_status.eq_ignore_ascii_case("UNIMPLEMENTED") {
        CairnError::unsupported(redacted)
    } else if status == 408 || status == 504 || rpc_status.eq_ignore_ascii_case("DEADLINE_EXCEEDED")
    {
        CairnError::timeout(redacted)
    } else {
        CairnError::protocol(redacted)
    }
}

#[async_trait]
impl DataSourceDriver for FirestoreDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Firestore
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let db = self.active_database()?;
        let path = format!("{}:listCollectionIds", self.documents_root_path(&db));
        let body = serde_json::to_vec(&serde_json::json!({ "pageSize": 1 }))?;
        let _ = self
            .send_firestore_request("POST", &path, body, &ctx.cancel)
            .await?;

        let target_mode = if is_loopback_url(&self.effective_endpoint_url) {
            "emulator"
        } else {
            "cloud"
        };

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("Cloud Firestore v1 ({}/{})", self.project_id, db)),
            detail: Some(format!(
                "{target_mode} • {} • {}",
                self.opts.auth.mode_label(),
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
        self.token_cache.clear();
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
impl DocumentDriver for FirestoreDriver {
    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let active = self.active_database()?;
        let mut dbs = vec![active.clone()];
        if active != DEFAULT_FIRESTORE_DATABASE {
            dbs.push(DEFAULT_FIRESTORE_DATABASE.to_string());
        }
        dbs.sort();
        dbs.dedup();
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let valid = validate_firestore_segment("database_id", database)?.to_string();
        let mut guard = self
            .active_database
            .write()
            .map_err(|_| CairnError::internal("firestore active_database lock poisoned"))?;
        *guard = valid;
        Ok(())
    }

    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        let db = self.active_database()?;
        self.list_collection_ids_for_db(&db, &ctx.cancel).await
    }

    async fn list_collections_in_database(
        &self,
        ctx: &ExecutionContext,
        database: Option<&str>,
    ) -> CairnResult<Vec<CollectionMeta>> {
        let db = match database.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => validate_firestore_segment("database_id", explicit)?.to_string(),
            None => self.active_database()?,
        };
        self.list_collection_ids_for_db(&db, &ctx.cancel).await
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let db = self.resolve_database(&spec.database)?;
        let coll_segments = validate_firestore_collection_path(&spec.collection)?;
        let coll_display = coll_segments.join("/");
        self.enforce_policy(ctx, &db, &coll_display, DocumentOpKind::Find, false)
            .await?;

        let op_cancel = ctx.cancel.child_token();
        let _guard = FirestoreRequestGuard::new(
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

        let compiled_query = compile_firestore_structured_query(&spec)?;
        let query_body = match compiled_query {
            CompiledFirestoreQuery::MatchNone => {
                // Statically unsatisfiable filter (e.g. `{"$or": []}`): short-circuit to 0 rows
                // cleanly without issuing a network request or falling back to an unfiltered scan.
                let handle = writer.finish()?;
                return Ok(DocumentExecutionOutcome {
                    handle,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                });
            }
            CompiledFirestoreQuery::Query(body) => body,
        };
        let query_payload = serde_json::to_vec(&query_body)?;
        let run_query_path = format!(
            "{}:runQuery",
            self.parent_documents_path(&db, &coll_segments)
        );

        let run_query_res = self
            .send_firestore_request("POST", &run_query_path, query_payload, &op_cancel)
            .await;

        let is_unfiltered = spec.filter_json.trim().is_empty() || spec.filter_json.trim() == "{}";
        let has_sort_or_proj = spec
            .sort_json
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty() && s != "{}")
            || spec
                .projection_json
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && s != "{}");

        match run_query_res {
            Ok(resp) => {
                if !resp.body.is_empty() {
                    let parsed: Value = serde_json::from_slice(&resp.body).map_err(|e| {
                        CairnError::protocol(format!(
                            "Firestore returned invalid `:runQuery` JSON: {e}"
                        ))
                    })?;
                    let rows = parsed.as_array().ok_or_else(|| {
                        CairnError::protocol("Firestore `:runQuery` response must be a JSON array")
                    })?;
                    let mut written = 0u64;
                    for entry in rows {
                        if op_cancel.is_cancelled() {
                            return Err(CairnError::Cancelled);
                        }
                        if let Some(lim) = spec.limit {
                            if written >= lim {
                                break;
                            }
                        }
                        if let Some(doc) = entry.get("document") {
                            let decoded = firestore_document_to_ext_json(doc)?;
                            writer.push_json_line(&serde_json::to_string(&decoded)?)?;
                            written = written.saturating_add(1);
                        }
                    }
                }
            }
            Err(CairnError::NotFound(_)) | Err(CairnError::Unsupported(_))
                if is_unfiltered && !has_sort_or_proj =>
            {
                // Fallback to paginated `GET .../documents/{collection}` listing when `:runQuery`
                // is unavailable on minimal/mock servers for unfiltered scans.
                let _ = self
                    .spill_list_documents(&db, &coll_segments, spec.limit, &mut writer, &op_cancel)
                    .await?;
            }
            Err(err) => return Err(err),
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
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Firestore document create is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll_segments = validate_firestore_collection_path(collection)?;
        let coll_display = coll_segments.join("/");
        self.enforce_policy(ctx, &db, &coll_display, DocumentOpKind::Insert, false)
            .await?;

        let doc_obj = parse_firestore_document_object(document_json)?;
        let (explicit_id, fields) = ext_json_to_firestore_fields(&doc_obj)?;
        self.create_document_raw(
            &db,
            &coll_segments,
            explicit_id.as_deref(),
            fields,
            &ctx.cancel,
        )
        .await
    }

    async fn replace_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Firestore document patch/update is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll_segments = validate_firestore_collection_path(collection)?;
        let coll_display = coll_segments.join("/");
        let filter_obj = parse_firestore_document_object(filter_json)?;
        let empty_filter = filter_obj.is_empty();
        self.enforce_policy(
            ctx,
            &db,
            &coll_display,
            DocumentOpKind::ReplaceOne,
            empty_filter,
        )
        .await?;

        let doc_id = self.validate_filter_identity(&db, &coll_segments, &filter_obj)?;
        let doc_obj = parse_firestore_document_object(replacement_json)?;
        self.validate_replacement_identity(&db, &coll_segments, &doc_id, &doc_obj)?;
        let (_, fields) = ext_json_to_firestore_fields(&doc_obj)?;

        let _ = self
            .patch_document_raw(&db, &coll_segments, &doc_id, fields, &ctx.cancel)
            .await?;
        Ok(1)
    }

    async fn delete_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Firestore document delete is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll_segments = validate_firestore_collection_path(collection)?;
        let coll_display = coll_segments.join("/");
        let filter_obj = parse_firestore_document_object(filter_json)?;
        let empty_filter = filter_obj.is_empty();
        self.enforce_policy(
            ctx,
            &db,
            &coll_display,
            DocumentOpKind::DeleteOne,
            empty_filter,
        )
        .await?;

        let doc_id = self.validate_filter_identity(&db, &coll_segments, &filter_obj)?;
        self.delete_document_raw(&db, &coll_segments, &doc_id, &ctx.cancel)
            .await
    }

    async fn insert_documents_batch(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Firestore batch document create is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }
        let mutations: Vec<FirestoreDocumentMutation> = documents_json
            .iter()
            .map(|doc| FirestoreDocumentMutation::Create {
                document_id: None,
                document_json: doc.clone(),
            })
            .collect();
        let summary = self
            .apply_document_mutations(ctx, database, collection, &mutations)
            .await?;
        Ok(summary.created)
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
        let db = self.active_database()?;
        let colls = self.list_collection_ids_for_db(&db, &ctx.cancel).await?;
        let endpoint_mode = if is_loopback_url(&self.effective_endpoint_url) {
            "emulator"
        } else {
            "cloud"
        };

        let metrics = vec![
            ServerMetricItem {
                key: "project_id".to_string(),
                label: "GCP Project".to_string(),
                value: self.project_id.clone(),
                unit: None,
                category: "Server".to_string(),
            },
            ServerMetricItem {
                key: "database_id".to_string(),
                label: "Firestore Database".to_string(),
                value: db.clone(),
                unit: None,
                category: "Server".to_string(),
            },
            ServerMetricItem {
                key: "endpoint_mode".to_string(),
                label: "Endpoint Mode".to_string(),
                value: endpoint_mode.to_string(),
                unit: None,
                category: "Server".to_string(),
            },
            ServerMetricItem {
                key: "auth_mode".to_string(),
                label: "Auth Mode".to_string(),
                value: self.opts.auth.mode_label().to_string(),
                unit: None,
                category: "Security".to_string(),
            },
            ServerMetricItem {
                key: "collection_count".to_string(),
                label: "Root Collections".to_string(),
                value: colls.len().to_string(),
                unit: None,
                category: "Storage".to_string(),
            },
        ];

        let summary = format!(
            "Cloud Firestore ({}/{}) • {} collections • {}",
            self.project_id,
            db,
            colls.len(),
            self.opts.auth.mode_label()
        );
        Ok(ServerMetricsSnapshot {
            engine: EngineId::Firestore,
            summary,
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }
}
