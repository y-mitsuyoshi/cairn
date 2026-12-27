//! Pure-Rust Azure Cosmos DB NoSQL REST API driver (`DocumentDriver`) backed by
//! `cairn_core::http_client` (`rustls`, zero OpenSSL, zero external SDKs).
//!
//! Capabilities & safety guarantees:
//! - Real Azure Cosmos DB REST API (`x-ms-version: 2018-12-31`, RFC 1123 UTC `x-ms-date`).
//! - Dual authentication:
//!   1. **Master Key Auth**: Pure-Rust HMAC-SHA256 signature (`type=master&ver=1.0&sig=...`)
//!      from `CredentialKind::CosmosMasterKey` (or `DatabasePassword` fallback).
//!   2. **Microsoft Entra ID (Azure AD) Auth**: `type=aad&ver=1.0&sig=...` obtained via
//!      `cairn_core::cloud_auth` (`AzureScope::CosmosDb`) with automatic `CloudTokenCache` TTL caching.
//! - Air-Gap enforcement via `enforce_air_gap_policy` (blocks external Azure endpoints while
//!   permitting local loopback Cosmos DB Emulators).
//! - Refuses transmitting credentials over plaintext `http://` to non-loopback hosts.
//! - Paginated `GET /dbs`, `GET /dbs/{db}/colls`, and `POST /dbs/{db}/colls/{coll}/docs` queries
//!   (`x-ms-continuation`) spilled into `0600` `NdjsonPageHandle` with `CancellationToken` support.
//! - Strictly enforces `read_only` mode and `PreExecutionPolicy` before every mutation.

pub mod protocol;

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::cloud_auth::{
    enforce_air_gap_policy, refresh_azure_token, request_azure_client_credentials_token,
    AzureScope, CloudAuthMode, CloudTokenCache,
};
use cairn_core::http_client::{
    percent_encode_path_segment, HttpClient, HttpClientConfig, HttpRequest, HttpResponse,
    HttpScheme, DEFAULT_HTTP_CONNECT_TIMEOUT, DEFAULT_HTTP_IO_TIMEOUT,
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

pub use protocol::{
    build_cosmos_aad_auth, build_cosmos_master_key_auth, build_cosmos_query_payload,
    extract_cosmos_doc_id, extract_cosmos_partition_key_header, format_rfc1123_date_from_unix_secs,
    format_rfc1123_date_now, get_cosmos_path_value, parse_cosmos_partition_key_paths,
    set_cosmos_path_value, validate_cosmos_resource_id, COSMOS_API_VERSION,
    DEFAULT_COSMOS_PAGE_SIZE, MAX_COSMOS_PAGE_SIZE,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const MAX_PAGINATION_PAGES: usize = 500;
const ENTRA_TOKEN_CACHE_KEY: &str = "cosmos_entra_access_token";

/// Authentication scheme for Azure Cosmos DB NoSQL REST API.
#[derive(Clone)]
pub enum CosmosDbAuth {
    /// Base64-encoded Cosmos DB Account Master Key (HMAC-SHA256 `type=master&ver=1.0&sig=...`).
    MasterKey(SecretString),
    /// Pre-acquired Microsoft Entra ID OAuth 2.0 access token (`type=aad&ver=1.0&sig=...`).
    EntraAccessToken(SecretString),
    /// Microsoft Entra ID OAuth 2.0 Client Credentials flow (cached in `CloudTokenCache`).
    EntraClientCredentials {
        tenant_id: String,
        client_id: String,
        client_secret: SecretString,
        /// Optional scope override; defaults to `AzureScope::CosmosDb.as_str()`.
        scope: Option<String>,
        /// Optional authority base URL override (e.g. local mock server for tests).
        authority_url_override: Option<String>,
    },
    /// Microsoft Entra ID OAuth 2.0 Refresh Token flow (cached in `CloudTokenCache`).
    EntraRefreshToken {
        tenant_id: String,
        client_id: String,
        refresh_token: SecretString,
        /// Optional scope override; defaults to `AzureScope::CosmosDb.as_str()`.
        scope: Option<String>,
        /// Optional authority base URL override (e.g. local mock server for tests).
        authority_url_override: Option<String>,
    },
}

impl CosmosDbAuth {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::MasterKey(_) => "master-key",
            Self::EntraAccessToken(_) => "entra-token",
            Self::EntraClientCredentials { .. } => "entra-client-secret",
            Self::EntraRefreshToken { .. } => "entra-refresh-token",
        }
    }
}

impl fmt::Debug for CosmosDbAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MasterKey(_) => f.write_str("CosmosDbAuth::MasterKey([REDACTED])"),
            Self::EntraAccessToken(_) => f.write_str("CosmosDbAuth::EntraAccessToken([REDACTED])"),
            Self::EntraClientCredentials {
                tenant_id,
                client_id,
                scope,
                authority_url_override,
                ..
            } => f
                .debug_struct("CosmosDbAuth::EntraClientCredentials")
                .field("tenant_id", tenant_id)
                .field("client_id", client_id)
                .field("client_secret", &"[REDACTED]")
                .field("scope", scope)
                .field(
                    "authority_url_override",
                    &authority_url_override.as_deref().map(Redactor::redact),
                )
                .finish(),
            Self::EntraRefreshToken {
                tenant_id,
                client_id,
                scope,
                authority_url_override,
                ..
            } => f
                .debug_struct("CosmosDbAuth::EntraRefreshToken")
                .field("tenant_id", tenant_id)
                .field("client_id", client_id)
                .field("refresh_token", &"[REDACTED]")
                .field("scope", scope)
                .field(
                    "authority_url_override",
                    &authority_url_override.as_deref().map(Redactor::redact),
                )
                .finish(),
        }
    }
}

/// Resolve `CosmosDbAuth` from a `ConnectionConfig` and `CredentialProvider`.
///
/// Resolution order:
/// 1. When `cloud_auth.auth_mode` is `AzureEntraClientSecret`, resolves `AzureClientSecret`.
/// 2. When `cloud_auth.auth_mode` is `AzureEntraDeviceCode` or `AzureCli`, resolves
///    `AzureRefreshToken` (falling back to `ApiToken`).
/// 3. Otherwise resolves `CredentialKind::CosmosMasterKey`, falling back to
///    `CredentialKind::DatabasePassword` and then `CredentialKind::ApiToken`.
pub async fn resolve_cosmos_auth(
    config: &ConnectionConfig,
    creds: &dyn CredentialProvider,
) -> CairnResult<CosmosDbAuth> {
    let cloud = config.cloud_auth.as_ref();
    let mode = cloud.map(|c| c.auth_mode).unwrap_or(CloudAuthMode::None);

    match mode {
        CloudAuthMode::AzureEntraClientSecret => {
            let tenant_id = cloud
                .and_then(|c| c.azure_tenant_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID client_secret auth requires `azure_tenant_id`",
                    )
                })?
                .to_string();
            let client_id = cloud
                .and_then(|c| c.azure_client_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID client_secret auth requires `azure_client_id`",
                    )
                })?
                .to_string();
            let client_secret = creds
                .resolve_secret(config.profile_id, CredentialKind::AzureClientSecret)
                .await?
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::auth_failed(
                        "missing Azure client secret (`azure_client_secret`) for Cosmos DB",
                    )
                })?;
            let scope = cloud
                .and_then(|c| c.azure_scope.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Ok(CosmosDbAuth::EntraClientCredentials {
                tenant_id,
                client_id,
                client_secret,
                scope,
                authority_url_override: None,
            })
        }
        CloudAuthMode::AzureEntraDeviceCode | CloudAuthMode::AzureCli => {
            if let Some(refresh_token) = creds
                .resolve_secret(config.profile_id, CredentialKind::AzureRefreshToken)
                .await?
                .filter(|s| !s.is_empty())
            {
                let tenant_id = cloud
                    .and_then(|c| c.azure_tenant_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input(
                            "Cosmos DB Entra ID refresh auth requires `azure_tenant_id`",
                        )
                    })?
                    .to_string();
                let client_id = cloud
                    .and_then(|c| c.azure_client_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input(
                            "Cosmos DB Entra ID refresh auth requires `azure_client_id`",
                        )
                    })?
                    .to_string();
                let scope = cloud
                    .and_then(|c| c.azure_scope.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                return Ok(CosmosDbAuth::EntraRefreshToken {
                    tenant_id,
                    client_id,
                    refresh_token,
                    scope,
                    authority_url_override: None,
                });
            }
            if let Some(tok) = creds
                .resolve_secret(config.profile_id, CredentialKind::ApiToken)
                .await?
                .filter(|s| !s.is_empty())
            {
                return Ok(CosmosDbAuth::EntraAccessToken(tok));
            }
            Err(CairnError::auth_failed(
                "missing Entra ID refresh token (`azure_refresh_token`) or access token (`api_token`) for Cosmos DB",
            ))
        }
        _ => {
            if let Some(key) = creds
                .resolve_secret(config.profile_id, CredentialKind::CosmosMasterKey)
                .await?
                .filter(|s| !s.is_empty())
            {
                return Ok(CosmosDbAuth::MasterKey(key));
            }
            if let Some(pwd) = creds
                .resolve_secret(config.profile_id, CredentialKind::DatabasePassword)
                .await?
                .filter(|s| !s.is_empty())
            {
                return Ok(CosmosDbAuth::MasterKey(pwd));
            }
            if let Some(tok) = creds
                .resolve_secret(config.profile_id, CredentialKind::ApiToken)
                .await?
                .filter(|s| !s.is_empty())
            {
                return Ok(CosmosDbAuth::EntraAccessToken(tok));
            }
            Err(CairnError::auth_failed(
                "missing Cosmos DB master key (`cosmos_master_key` / `database_password`) or Entra ID token",
            ))
        }
    }
}

/// Connection options for Azure Cosmos DB NoSQL API (cloud or local Cosmos Emulator).
#[derive(Clone)]
pub struct CosmosDbConnectOptions {
    /// Account endpoint URL (e.g. `https://<account>.documents.azure.com:443` or `http://127.0.0.1:8081`).
    pub endpoint_url: String,
    /// Optional default database ID.
    pub default_database: Option<String>,
    /// Authentication strategy (Master Key HMAC-SHA256 or Microsoft Entra ID).
    pub auth: CosmosDbAuth,
    /// Optional SSH tunnel local loopback address (preserves real remote TLS SNI).
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    /// Air-Gapped offline mode: blocks non-loopback Azure endpoints while allowing loopback emulators.
    pub air_gapped: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for CosmosDbConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbConnectOptions")
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("default_database", &self.default_database)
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

/// Structured mutation applied by [`CosmosDbDriver::apply_document_mutations`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CosmosDocumentMutation {
    /// Insert a new document (`POST /dbs/{db}/colls/{coll}/docs`).
    Insert {
        document_json: String,
        partition_key_json: Option<String>,
    },
    /// Replace or upsert a document (`POST /dbs/{db}/colls/{coll}/docs` with `x-ms-documentdb-is-upsert: true`).
    Upsert {
        document_json: String,
        partition_key_json: Option<String>,
    },
    /// Delete a document by `id` (`DELETE /dbs/{db}/colls/{coll}/docs/{id}`).
    Delete {
        id: String,
        partition_key_json: Option<String>,
    },
}

/// Outcome summary returned by [`CosmosDbDriver::apply_document_mutations`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CosmosMutationSummary {
    pub inserted: u64,
    pub upserted: u64,
    pub deleted: u64,
}

struct CosmosRequestGuard {
    request_id: Uuid,
    active: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl CosmosRequestGuard {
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

impl Drop for CosmosRequestGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async Azure Cosmos DB NoSQL driver implementing `DataSourceDriver` and `DocumentDriver`.
pub struct CosmosDbDriver {
    opts: CosmosDbConnectOptions,
    client: HttpClient,
    base_path: String,
    active_database: RwLock<Option<String>>,
    partition_key_cache: RwLock<HashMap<(String, String), Vec<String>>>,
    token_cache: CloudTokenCache,
    token_refresh_lock: tokio::sync::Mutex<()>,
    token_epoch: AtomicU64,
    active_refresh_token: RwLock<Option<SecretString>>,
    policy: Arc<dyn PreExecutionPolicy>,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    disconnected: AtomicBool,
}

impl CosmosDbDriver {
    /// Connect to Azure Cosmos DB (or local Cosmos Emulator) using `DefaultSafetyPolicy` and
    /// verify connectivity & authentication via `GET /dbs`.
    pub async fn connect(opts: CosmosDbConnectOptions) -> CairnResult<Self> {
        Self::connect_with_policy(opts, Arc::new(DefaultSafetyPolicy::new())).await
    }

    /// Connect to Azure Cosmos DB with a custom `PreExecutionPolicy` DI hook.
    pub async fn connect_with_policy(
        opts: CosmosDbConnectOptions,
        policy: Arc<dyn PreExecutionPolicy>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        enforce_air_gap_policy(opts.air_gapped, &opts.endpoint_url)?;

        if let Some(ref db) = opts.default_database {
            let trimmed = db.trim();
            if !trimmed.is_empty() {
                validate_cosmos_resource_id("database", trimmed)?;
            }
        }

        let (client, base_path) = build_cosmos_client(&opts)?;
        let default_db = opts
            .default_database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);

        let initial_refresh_token = match &opts.auth {
            CosmosDbAuth::EntraRefreshToken { refresh_token, .. } => Some(refresh_token.clone()),
            _ => None,
        };

        let driver = Self {
            opts,
            client,
            base_path,
            active_database: RwLock::new(default_db),
            partition_key_cache: RwLock::new(HashMap::new()),
            token_cache: CloudTokenCache::new(),
            token_refresh_lock: tokio::sync::Mutex::new(()),
            token_epoch: AtomicU64::new(0),
            active_refresh_token: RwLock::new(initial_refresh_token),
            policy,
            spill_dir,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            disconnected: AtomicBool::new(false),
        };

        // Verify connectivity & auth with minimal `GET /dbs` probe.
        let cancel = CancellationToken::new();
        let _ = driver
            .send_cosmos_request(
                "GET",
                "/dbs",
                "dbs",
                "",
                &[("x-ms-max-item-count", "1")],
                Vec::new(),
                &cancel,
            )
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.opts.read_only
    }

    pub fn is_air_gapped(&self) -> bool {
        self.opts.air_gapped
    }

    pub fn active_database(&self) -> CairnResult<Option<String>> {
        self.active_database
            .read()
            .map(|g| g.clone())
            .map_err(|_| CairnError::internal("cosmosdb active_database lock poisoned"))
    }

    /// Execute a document query and stream paginated results into an `NdjsonPageHandle`
    /// (`NdjsonSpillPager`). Delegates to `DocumentDriver::execute_find`.
    pub async fn find_stream(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        self.execute_find(ctx, spec).await
    }

    /// Apply a sequence of typed document mutations (`Insert`, `Upsert`, `Delete`) against a
    /// Cosmos DB container, strictly enforcing `read_only` mode and `PreExecutionPolicy`.
    pub async fn apply_document_mutations(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        mutations: &[CosmosDocumentMutation],
    ) -> CairnResult<CosmosMutationSummary> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Cosmos DB document mutations are blocked in read-only mode",
            ));
        }

        let db = self.resolve_database(database)?;
        let coll = validate_cosmos_resource_id("container", collection)?.to_string();

        if mutations.is_empty() {
            return Ok(CosmosMutationSummary::default());
        }

        // Evaluate PreExecutionPolicy upfront for every mutation kind before sending writes.
        for mutation in mutations {
            let op_kind = match mutation {
                CosmosDocumentMutation::Insert { .. } => DocumentOpKind::Insert,
                CosmosDocumentMutation::Upsert { .. } => DocumentOpKind::ReplaceOne,
                CosmosDocumentMutation::Delete { .. } => DocumentOpKind::DeleteOne,
            };
            self.enforce_policy(ctx, &db, &coll, op_kind, false).await?;
        }

        let mut summary = CosmosMutationSummary::default();
        let pk_paths = self
            .get_or_fetch_partition_key_paths(&db, &coll, &ctx.cancel)
            .await?;

        for mutation in mutations {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            match mutation {
                CosmosDocumentMutation::Insert {
                    document_json,
                    partition_key_json,
                } => {
                    let mut doc_obj = parse_cosmos_document_object(document_json)?;
                    let _ = normalize_cosmos_document_id(&mut doc_obj, true)?;
                    let pk_header = match partition_key_json
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(explicit) => explicit.to_string(),
                        None => extract_cosmos_partition_key_header(&doc_obj, &pk_paths)?,
                    };
                    self.post_document(&db, &coll, &doc_obj, &pk_header, false, &ctx.cancel)
                        .await?;
                    summary.inserted = summary.inserted.saturating_add(1);
                }
                CosmosDocumentMutation::Upsert {
                    document_json,
                    partition_key_json,
                } => {
                    let mut doc_obj = parse_cosmos_document_object(document_json)?;
                    let _ = normalize_cosmos_document_id(&mut doc_obj, false)?;
                    let pk_header = match partition_key_json
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(explicit) => explicit.to_string(),
                        None => extract_cosmos_partition_key_header(&doc_obj, &pk_paths)?,
                    };
                    self.post_document(&db, &coll, &doc_obj, &pk_header, true, &ctx.cancel)
                        .await?;
                    summary.upserted = summary.upserted.saturating_add(1);
                }
                CosmosDocumentMutation::Delete {
                    id,
                    partition_key_json,
                } => {
                    let doc_id = validate_cosmos_resource_id("document id", id)?;
                    let pk_header = match partition_key_json
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(explicit) => explicit.to_string(),
                        None => {
                            let mut synthetic = Map::new();
                            synthetic.insert("id".to_string(), Value::String(doc_id.to_string()));
                            extract_cosmos_partition_key_header(&synthetic, &pk_paths)?
                        }
                    };
                    let deleted = self
                        .delete_document_by_id(&db, &coll, doc_id, &pk_header, &ctx.cancel)
                        .await?;
                    summary.deleted = summary.deleted.saturating_add(deleted);
                }
            }
        }

        Ok(summary)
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
            engine: EngineId::CosmosDb,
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

    fn resolve_database(&self, requested: &str) -> CairnResult<String> {
        let trimmed = requested.trim();
        if !trimmed.is_empty() {
            return Ok(validate_cosmos_resource_id("database", trimmed)?.to_string());
        }
        if let Some(active) = self.active_database()? {
            return Ok(active);
        }
        Err(CairnError::invalid_input(
            "Cosmos DB database ID is required (pass database in query or configure default_database)",
        ))
    }

    async fn resolve_authorization_header(
        &self,
        verb: &str,
        resource_type: &str,
        resource_link: &str,
        rfc1123_date: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<(String, u64)> {
        match &self.opts.auth {
            CosmosDbAuth::MasterKey(key) => Ok((
                build_cosmos_master_key_auth(
                    verb,
                    resource_type,
                    resource_link,
                    rfc1123_date,
                    key,
                )?,
                0,
            )),
            CosmosDbAuth::EntraAccessToken(token) => Ok((build_cosmos_aad_auth(token)?, 0)),
            CosmosDbAuth::EntraClientCredentials {
                tenant_id,
                client_id,
                client_secret,
                scope,
                authority_url_override,
            } => {
                let fast_epoch = self.token_epoch.load(Ordering::Acquire);
                if let Some(cached) = self.token_cache.get_valid(ENTRA_TOKEN_CACHE_KEY) {
                    return Ok((build_cosmos_aad_auth(&cached)?, fast_epoch));
                }
                let _refresh_guard = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(CairnError::Cancelled),
                    guard = self.token_refresh_lock.lock() => guard,
                };
                // Double-check cache under lock so concurrent callers do not stampede Entra ID.
                let locked_epoch = self.token_epoch.load(Ordering::Acquire);
                if let Some(cached) = self.token_cache.get_valid(ENTRA_TOKEN_CACHE_KEY) {
                    return Ok((build_cosmos_aad_auth(&cached)?, locked_epoch));
                }
                let effective_scope = scope
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| AzureScope::CosmosDb.as_str());
                let resp = request_azure_client_credentials_token(
                    tenant_id,
                    client_id,
                    client_secret,
                    effective_scope,
                    authority_url_override.as_deref(),
                    self.opts.air_gapped,
                    cancel,
                )
                .await?;
                self.token_cache.insert_with_ttl(
                    ENTRA_TOKEN_CACHE_KEY,
                    resp.access_token.clone(),
                    resp.expires_in,
                );
                let new_epoch = self.token_epoch.fetch_add(1, Ordering::AcqRel) + 1;
                Ok((build_cosmos_aad_auth(&resp.access_token)?, new_epoch))
            }
            CosmosDbAuth::EntraRefreshToken {
                tenant_id,
                client_id,
                refresh_token,
                scope,
                authority_url_override,
            } => {
                let fast_epoch = self.token_epoch.load(Ordering::Acquire);
                if let Some(cached) = self.token_cache.get_valid(ENTRA_TOKEN_CACHE_KEY) {
                    return Ok((build_cosmos_aad_auth(&cached)?, fast_epoch));
                }
                let _refresh_guard = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(CairnError::Cancelled),
                    guard = self.token_refresh_lock.lock() => guard,
                };
                // Double-check cache under lock so rolling Entra refresh tokens are never raced.
                let locked_epoch = self.token_epoch.load(Ordering::Acquire);
                if let Some(cached) = self.token_cache.get_valid(ENTRA_TOKEN_CACHE_KEY) {
                    return Ok((build_cosmos_aad_auth(&cached)?, locked_epoch));
                }
                let current_refresh = self
                    .active_refresh_token
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_else(|| refresh_token.clone());
                let effective_scope = scope
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| AzureScope::CosmosDb.as_str());
                let resp = refresh_azure_token(
                    tenant_id,
                    client_id,
                    &current_refresh,
                    effective_scope,
                    authority_url_override.as_deref(),
                    self.opts.air_gapped,
                    cancel,
                )
                .await?;
                // Preserve rotated rolling Entra ID refresh token so subsequent refreshes succeed.
                if let Some(rotated_rt) = resp
                    .refresh_token
                    .filter(|rt| !rt.expose().trim().is_empty())
                {
                    if let Ok(mut guard) = self.active_refresh_token.write() {
                        *guard = Some(rotated_rt);
                    }
                }
                self.token_cache.insert_with_ttl(
                    ENTRA_TOKEN_CACHE_KEY,
                    resp.access_token.clone(),
                    resp.expires_in,
                );
                let new_epoch = self.token_epoch.fetch_add(1, Ordering::AcqRel) + 1;
                Ok((build_cosmos_aad_auth(&resp.access_token)?, new_epoch))
            }
        }
    }

    async fn invalidate_cached_entra_token_if_epoch(
        &self,
        expected_epoch: u64,
        cancel: &CancellationToken,
    ) -> CairnResult<()> {
        let _refresh_guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CairnError::Cancelled),
            guard = self.token_refresh_lock.lock() => guard,
        };
        if self.token_epoch.load(Ordering::Acquire) == expected_epoch {
            self.token_cache.invalidate(ENTRA_TOKEN_CACHE_KEY);
        }
        Ok(())
    }

    fn uses_cached_entra_token(&self) -> bool {
        matches!(
            self.opts.auth,
            CosmosDbAuth::EntraClientCredentials { .. } | CosmosDbAuth::EntraRefreshToken { .. }
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_cosmos_request(
        &self,
        method: &str,
        relative_path: &str,
        resource_type: &str,
        resource_link: &str,
        extra_headers: &[(&str, &str)],
        body: Vec<u8>,
        cancel: &CancellationToken,
    ) -> CairnResult<HttpResponse> {
        if self.disconnected.load(Ordering::SeqCst) {
            return Err(CairnError::network("Cosmos DB driver is disconnected"));
        }
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        enforce_air_gap_policy(self.opts.air_gapped, &self.opts.endpoint_url)?;

        let path = if self.base_path.is_empty() {
            relative_path.to_string()
        } else {
            format!("{}{}", self.base_path, relative_path)
        };

        let can_retry_auth = self.uses_cached_entra_token();
        let mut body_opt = Some(body);
        for attempt in 0..2 {
            let rfc1123_date = format_rfc1123_date_now();
            let (auth_header, used_epoch) = self
                .resolve_authorization_header(
                    method,
                    resource_type,
                    resource_link,
                    &rfc1123_date,
                    cancel,
                )
                .await?;

            let mut req = HttpRequest::new(method, path.clone())
                .header("x-ms-version", COSMOS_API_VERSION)
                .header("x-ms-date", rfc1123_date)
                .header("Authorization", auth_header)
                .header("Accept", "application/json");
            for (k, v) in extra_headers {
                req = req.header(*k, *v);
            }
            let req_body = if attempt == 0 && can_retry_auth {
                body_opt.clone().unwrap_or_default()
            } else {
                body_opt.take().unwrap_or_default()
            };
            req = req.body(req_body);

            let resp = self.client.send(&req, cancel).await?;
            if resp.status == 401 && attempt == 0 && can_retry_auth {
                // Evict stale/revoked cached Entra token only if another task has not already
                // rotated to a newer token epoch, then retry once.
                self.invalidate_cached_entra_token_if_epoch(used_epoch, cancel)
                    .await?;
                continue;
            }
            if !resp.is_success() {
                return Err(map_cosmos_http_error(
                    resp.status,
                    &resp.body_string_lossy(),
                ));
            }
            return Ok(resp);
        }

        Err(CairnError::auth_failed(
            "Cosmos DB authentication failed after refreshing token",
        ))
    }

    async fn list_all_database_ids(&self, cancel: &CancellationToken) -> CairnResult<Vec<String>> {
        let mut dbs = Vec::new();
        let mut continuation: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let page_size = DEFAULT_COSMOS_PAGE_SIZE.to_string();
            let mut headers: Vec<(&str, &str)> = vec![("x-ms-max-item-count", &page_size)];
            if let Some(ref token) = continuation {
                headers.push(("x-ms-continuation", token.as_str()));
            }
            let resp = self
                .send_cosmos_request("GET", "/dbs", "dbs", "", &headers, Vec::new(), cancel)
                .await?;
            let parsed: Value = serde_json::from_slice(&resp.body).map_err(|e| {
                CairnError::protocol(format!("Cosmos DB returned invalid `/dbs` JSON: {e}"))
            })?;
            if let Some(arr) = parsed.get("Databases").and_then(Value::as_array) {
                for db in arr {
                    if let Some(id) = db
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        dbs.push(id.to_string());
                    }
                }
            }
            match resp
                .header("x-ms-continuation")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(next) if continuation.as_deref() != Some(next) => {
                    continuation = Some(next.to_string());
                }
                _ => break,
            }
        }
        dbs.sort();
        dbs.dedup();
        Ok(dbs)
    }

    async fn list_containers_for_db(
        &self,
        db: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<CollectionMeta>> {
        let valid_db = validate_cosmos_resource_id("database", db)?;
        let encoded_db = percent_encode_path_segment(valid_db);
        let rel_path = format!("/dbs/{encoded_db}/colls");
        let resource_link = format!("dbs/{valid_db}");

        let mut collections = Vec::new();
        let mut continuation: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let page_size = DEFAULT_COSMOS_PAGE_SIZE.to_string();
            let mut headers: Vec<(&str, &str)> = vec![("x-ms-max-item-count", &page_size)];
            if let Some(ref token) = continuation {
                headers.push(("x-ms-continuation", token.as_str()));
            }
            let resp = self
                .send_cosmos_request(
                    "GET",
                    &rel_path,
                    "colls",
                    &resource_link,
                    &headers,
                    Vec::new(),
                    cancel,
                )
                .await?;
            let parsed: Value = serde_json::from_slice(&resp.body).map_err(|e| {
                CairnError::protocol(format!("Cosmos DB returned invalid `/colls` JSON: {e}"))
            })?;
            if let Some(arr) = parsed.get("DocumentCollections").and_then(Value::as_array) {
                for coll in arr {
                    if let Some(id) = coll
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let pk_paths = parse_cosmos_partition_key_paths(coll);
                        if !pk_paths.is_empty() {
                            if let Ok(mut cache) = self.partition_key_cache.write() {
                                cache.insert((valid_db.to_string(), id.to_string()), pk_paths);
                            }
                        }
                        collections.push(CollectionMeta {
                            database: valid_db.to_string(),
                            name: id.to_string(),
                            estimated_document_count: None,
                        });
                    }
                }
            }
            match resp
                .header("x-ms-continuation")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(next) if continuation.as_deref() != Some(next) => {
                    continuation = Some(next.to_string());
                }
                _ => break,
            }
        }
        collections.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(collections)
    }

    async fn get_or_fetch_partition_key_paths(
        &self,
        db: &str,
        coll: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<String>> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if let Ok(cache) = self.partition_key_cache.read() {
            if let Some(paths) = cache.get(&(db.to_string(), coll.to_string())) {
                return Ok(paths.clone());
            }
        }
        let encoded_db = percent_encode_path_segment(db);
        let encoded_coll = percent_encode_path_segment(coll);
        let rel_path = format!("/dbs/{encoded_db}/colls/{encoded_coll}");
        let resource_link = format!("dbs/{db}/colls/{coll}");
        match self
            .send_cosmos_request(
                "GET",
                &rel_path,
                "colls",
                &resource_link,
                &[],
                Vec::new(),
                cancel,
            )
            .await
        {
            Ok(resp) => {
                if let Ok(parsed) = serde_json::from_slice::<Value>(&resp.body) {
                    let paths = parse_cosmos_partition_key_paths(&parsed);
                    if !paths.is_empty() {
                        if let Ok(mut cache) = self.partition_key_cache.write() {
                            cache.insert((db.to_string(), coll.to_string()), paths.clone());
                        }
                        return Ok(paths);
                    }
                }
                Ok(vec!["/id".to_string()])
            }
            Err(CairnError::Cancelled) => Err(CairnError::Cancelled),
            Err(_) => Ok(vec!["/id".to_string()]),
        }
    }

    async fn post_document(
        &self,
        db: &str,
        coll: &str,
        doc: &Map<String, Value>,
        partition_key_header: &str,
        upsert: bool,
        cancel: &CancellationToken,
    ) -> CairnResult<Value> {
        let encoded_db = percent_encode_path_segment(db);
        let encoded_coll = percent_encode_path_segment(coll);
        let rel_path = format!("/dbs/{encoded_db}/colls/{encoded_coll}/docs");
        let resource_link = format!("dbs/{db}/colls/{coll}");
        let payload = serde_json::to_vec(&Value::Object(doc.clone()))?;

        let mut headers = vec![
            ("Content-Type", "application/json"),
            ("x-ms-documentdb-partitionkey", partition_key_header),
        ];
        if upsert {
            headers.push(("x-ms-documentdb-is-upsert", "true"));
        }

        let resp = self
            .send_cosmos_request(
                "POST",
                &rel_path,
                "docs",
                &resource_link,
                &headers,
                payload,
                cancel,
            )
            .await?;
        if resp.body.is_empty() {
            return Ok(Value::Object(doc.clone()));
        }
        serde_json::from_slice(&resp.body).map_err(|e| {
            CairnError::protocol(format!("Cosmos DB returned invalid document JSON: {e}"))
        })
    }

    async fn delete_document_by_id(
        &self,
        db: &str,
        coll: &str,
        doc_id: &str,
        partition_key_header: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<u64> {
        let encoded_db = percent_encode_path_segment(db);
        let encoded_coll = percent_encode_path_segment(coll);
        let encoded_id = percent_encode_path_segment(doc_id);
        let rel_path = format!("/dbs/{encoded_db}/colls/{encoded_coll}/docs/{encoded_id}");
        let resource_link = format!("dbs/{db}/colls/{coll}/docs/{doc_id}");

        let headers = [("x-ms-documentdb-partitionkey", partition_key_header)];
        match self
            .send_cosmos_request(
                "DELETE",
                &rel_path,
                "docs",
                &resource_link,
                &headers,
                Vec::new(),
                cancel,
            )
            .await
        {
            Ok(_) => Ok(1),
            Err(CairnError::NotFound(_)) => Ok(0),
            Err(err) => Err(err),
        }
    }
}

fn parse_cosmos_document_object(raw_json: &str) -> CairnResult<Map<String, Value>> {
    let parsed: Value = serde_json::from_str(raw_json)
        .map_err(|e| CairnError::invalid_input(format!("invalid Cosmos DB document JSON: {e}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(CairnError::invalid_input(
            "Cosmos DB document payload must be a JSON object",
        )),
    }
}

/// Normalize a Cosmos DB document's `id` field before insert/upsert:
/// - If `"id"` is present, validates it as a non-empty Cosmos resource ID.
/// - Otherwise if `"_id"` is present, maps `"_id"` to Cosmos `"id"` (removing `"_id"`).
/// - Otherwise generates a UUID v4 when `generate_if_missing` is `true`, or returns an error.
fn normalize_cosmos_document_id(
    doc_obj: &mut Map<String, Value>,
    generate_if_missing: bool,
) -> CairnResult<String> {
    if let Some(raw_id) = doc_obj.get("id") {
        let id_str = raw_id.as_str().ok_or_else(|| {
            CairnError::invalid_input("Cosmos DB document `id` must be a non-empty string")
        })?;
        let valid = validate_cosmos_resource_id("document id", id_str)?.to_string();
        doc_obj.insert("id".to_string(), Value::String(valid.clone()));
        return Ok(valid);
    }

    if let Some(raw_underscore_id) = doc_obj.remove("_id") {
        match raw_underscore_id {
            Value::Null if generate_if_missing => {}
            Value::String(s) => {
                let valid = validate_cosmos_resource_id("document id", &s)?.to_string();
                doc_obj.insert("id".to_string(), Value::String(valid.clone()));
                return Ok(valid);
            }
            _ => {
                return Err(CairnError::invalid_input(
                    "Cosmos DB document `_id` must be a non-empty string",
                ));
            }
        }
    }

    if generate_if_missing {
        let generated = Uuid::new_v4().to_string();
        doc_obj.insert("id".to_string(), Value::String(generated.clone()));
        Ok(generated)
    } else {
        Err(CairnError::invalid_input(
            "Cosmos DB document operation requires a non-empty string `id` field",
        ))
    }
}

/// Validate target document ID from a replace/delete filter, rejecting conflicting `id` vs `_id`.
fn validate_cosmos_filter_doc_id(filter_obj: &Map<String, Value>) -> CairnResult<String> {
    let target_id = extract_cosmos_doc_id(filter_obj)?;
    if let (Some(id_val), Some(uid_val)) = (filter_obj.get("id"), filter_obj.get("_id")) {
        if !uid_val.is_null() {
            let id_str = id_val.as_str().map(str::trim).unwrap_or("");
            let uid_str = uid_val.as_str().map(str::trim).ok_or_else(|| {
                CairnError::invalid_input("Cosmos DB filter `_id` must be a string")
            })?;
            if id_str != uid_str {
                return Err(CairnError::invalid_input(
                    "Cosmos DB filter specifies conflicting `id` and `_id` values",
                ));
            }
        }
    }
    Ok(target_id)
}

fn build_cosmos_client(opts: &CosmosDbConnectOptions) -> CairnResult<(HttpClient, String)> {
    let raw_url = opts.endpoint_url.trim();
    if raw_url.is_empty() {
        return Err(CairnError::invalid_input(
            "Cosmos DB endpoint_url cannot be empty",
        ));
    }

    let (mut http_cfg, base_path) = HttpClientConfig::from_url(raw_url)?;
    upgrade_to_https_if_requested(&mut http_cfg, raw_url, opts.tls.enabled);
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

    // Security guardrail: never transmit Cosmos master keys or Entra tokens over plaintext HTTP
    // to non-loopback hosts.
    if matches!(http_cfg.scheme, HttpScheme::Http) && !http_cfg.is_loopback_host() {
        return Err(CairnError::tls(
            "refusing to transmit Azure Cosmos DB credentials over plaintext HTTP to a \
             non-loopback host; enable HTTPS/TLS",
        ));
    }

    let client = HttpClient::new(http_cfg)?;
    Ok((client, base_path))
}

fn map_cosmos_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("code").and_then(Value::as_str))
        .unwrap_or("");
    let message = parsed
        .as_ref()
        .and_then(|v| v.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| error_body_preview(body));

    let raw_msg = if code.is_empty() {
        format!("Cosmos DB HTTP {status}: {message}")
    } else {
        format!("Cosmos DB {code} (HTTP {status}): {message}")
    };
    let redacted = Redactor::redact(&raw_msg);

    if status == 401
        || status == 403
        || code.eq_ignore_ascii_case("Unauthorized")
        || code.eq_ignore_ascii_case("Forbidden")
    {
        CairnError::auth_failed(redacted)
    } else if status == 404 || code.eq_ignore_ascii_case("NotFound") {
        CairnError::not_found(redacted)
    } else if status == 400 || code.eq_ignore_ascii_case("BadRequest") {
        CairnError::invalid_input(redacted)
    } else if status == 408 || status == 504 || code.eq_ignore_ascii_case("RequestTimeout") {
        CairnError::timeout(redacted)
    } else {
        CairnError::protocol(redacted)
    }
}

#[async_trait]
impl DataSourceDriver for CosmosDbDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::CosmosDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let resp = self
            .send_cosmos_request(
                "GET",
                "/dbs",
                "dbs",
                "",
                &[("x-ms-max-item-count", "1")],
                Vec::new(),
                &ctx.cancel,
            )
            .await?;

        let svc_ver = resp
            .header("x-ms-serviceversion")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|v| format!("Azure Cosmos DB ({v})"))
            .unwrap_or_else(|| format!("Azure Cosmos DB ({COSMOS_API_VERSION})"));

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(svc_ver),
            detail: Some(format!(
                "{} • {}",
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
impl DocumentDriver for CosmosDbDriver {
    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        self.list_all_database_ids(&ctx.cancel).await
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let valid = validate_cosmos_resource_id("database", database)?.to_string();
        let mut guard = self
            .active_database
            .write()
            .map_err(|_| CairnError::internal("cosmosdb active_database lock poisoned"))?;
        *guard = Some(valid);
        Ok(())
    }

    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        let active = self.active_database()?;
        self.list_collections_in_database(ctx, active.as_deref())
            .await
    }

    async fn list_collections_in_database(
        &self,
        ctx: &ExecutionContext,
        database: Option<&str>,
    ) -> CairnResult<Vec<CollectionMeta>> {
        let explicit = database
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(db) = explicit {
            return self.list_containers_for_db(&db, &ctx.cancel).await;
        }
        let dbs = self.list_all_database_ids(&ctx.cancel).await?;
        let mut all = Vec::new();
        for db in dbs {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut colls = self.list_containers_for_db(&db, &ctx.cancel).await?;
            all.append(&mut colls);
        }
        all.sort_by(|a, b| {
            a.database
                .cmp(&b.database)
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(all)
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let db = self.resolve_database(&spec.database)?;
        let coll = validate_cosmos_resource_id("container", &spec.collection)?.to_string();
        self.enforce_policy(ctx, &db, &coll, DocumentOpKind::Find, false)
            .await?;

        let op_cancel = ctx.cancel.child_token();
        let _guard = CosmosRequestGuard::new(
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

        let query_body = build_cosmos_query_payload(&spec)?;
        let payload = serde_json::to_vec(&query_body)?;

        let encoded_db = percent_encode_path_segment(&db);
        let encoded_coll = percent_encode_path_segment(&coll);
        let rel_path = format!("/dbs/{encoded_db}/colls/{encoded_coll}/docs");
        let resource_link = format!("dbs/{db}/colls/{coll}");

        let mut written = 0u64;
        let mut continuation: Option<String> = None;

        for _ in 0..MAX_PAGINATION_PAGES {
            if op_cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            if spec.limit.is_some_and(|lim| written >= lim) {
                break;
            }
            let page_size = match spec.limit {
                Some(lim) => lim.saturating_sub(written).clamp(1, MAX_COSMOS_PAGE_SIZE),
                None => DEFAULT_COSMOS_PAGE_SIZE,
            };
            let page_size_str = page_size.to_string();

            let mut headers = vec![
                ("Content-Type", "application/query+json"),
                ("x-ms-documentdb-isquery", "true"),
                ("x-ms-documentdb-query-enablecrosspartition", "true"),
                ("x-ms-max-item-count", page_size_str.as_str()),
            ];
            if let Some(ref token) = continuation {
                headers.push(("x-ms-continuation", token.as_str()));
            }

            let resp = self
                .send_cosmos_request(
                    "POST",
                    &rel_path,
                    "docs",
                    &resource_link,
                    &headers,
                    payload.clone(),
                    &op_cancel,
                )
                .await?;

            let parsed: Value = serde_json::from_slice(&resp.body).map_err(|e| {
                CairnError::protocol(format!("Cosmos DB returned invalid query JSON: {e}"))
            })?;

            if let Some(docs) = parsed.get("Documents").and_then(Value::as_array) {
                for doc in docs {
                    if op_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if let Some(lim) = spec.limit {
                        if written >= lim {
                            break;
                        }
                    }
                    writer.push_json_line(&serde_json::to_string(doc)?)?;
                    written = written.saturating_add(1);
                }
            }

            if spec.limit.is_some_and(|lim| written >= lim) {
                break;
            }

            match resp
                .header("x-ms-continuation")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(next) if continuation.as_deref() != Some(next) => {
                    continuation = Some(next.to_string());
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
        database: &str,
        collection: &str,
        document_json: &str,
    ) -> CairnResult<String> {
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Cosmos DB document insert is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll = validate_cosmos_resource_id("container", collection)?.to_string();
        self.enforce_policy(ctx, &db, &coll, DocumentOpKind::Insert, false)
            .await?;

        let mut doc_obj = parse_cosmos_document_object(document_json)?;
        let doc_id = normalize_cosmos_document_id(&mut doc_obj, true)?;

        let pk_paths = self
            .get_or_fetch_partition_key_paths(&db, &coll, &ctx.cancel)
            .await?;
        let pk_header = extract_cosmos_partition_key_header(&doc_obj, &pk_paths)?;
        let resp_doc = self
            .post_document(&db, &coll, &doc_obj, &pk_header, false, &ctx.cancel)
            .await?;
        let returned_id = resp_doc
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(doc_id);
        Ok(returned_id)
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
                "Cosmos DB document replace/upsert is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll = validate_cosmos_resource_id("container", collection)?.to_string();
        let filter_obj = parse_cosmos_document_object(filter_json)?;
        let empty_filter = filter_obj.is_empty();
        self.enforce_policy(ctx, &db, &coll, DocumentOpKind::ReplaceOne, empty_filter)
            .await?;

        let target_id = validate_cosmos_filter_doc_id(&filter_obj)?;
        let mut doc_obj = parse_cosmos_document_object(replacement_json)?;

        if let Some(existing_id_val) = doc_obj.get("id") {
            let existing_id = existing_id_val.as_str().ok_or_else(|| {
                CairnError::invalid_input("Cosmos DB replace_document `id` must be a string")
            })?;
            if existing_id.trim() != target_id {
                return Err(CairnError::invalid_input(
                    "Cosmos DB replace_document cannot mutate document `id`",
                ));
            }
            doc_obj.insert("id".to_string(), Value::String(target_id.clone()));
        }
        if let Some(existing_uid_val) = doc_obj.get("_id") {
            if !existing_uid_val.is_null() {
                let existing_uid = existing_uid_val.as_str().ok_or_else(|| {
                    CairnError::invalid_input("Cosmos DB replace_document `_id` must be a string")
                })?;
                if existing_uid.trim() != target_id {
                    return Err(CairnError::invalid_input(
                        "Cosmos DB replace_document cannot mutate document `_id`",
                    ));
                }
            }
            if !doc_obj.contains_key("id") {
                doc_obj.remove("_id");
            }
        }
        if !doc_obj.contains_key("id") {
            doc_obj.insert("id".to_string(), Value::String(target_id));
        }

        let pk_paths = self
            .get_or_fetch_partition_key_paths(&db, &coll, &ctx.cancel)
            .await?;
        // Enforce partition key immutability so replace_document never silently upserts a
        // duplicate document in a different logical partition.
        for pk_path in &pk_paths {
            let filter_pk = get_cosmos_path_value(&filter_obj, pk_path);
            let doc_pk = get_cosmos_path_value(&doc_obj, pk_path);
            match (filter_pk, doc_pk) {
                (Some(fv), Some(dv)) if fv != dv => {
                    return Err(CairnError::invalid_input(format!(
                        "Cosmos DB replace_document cannot mutate partition key `{pk_path}`"
                    )));
                }
                (Some(fv), None) => {
                    set_cosmos_path_value(&mut doc_obj, pk_path, fv.clone())?;
                }
                (None, Some(_)) if pk_path.trim() != "/id" => {
                    return Err(CairnError::invalid_input(format!(
                        "Cosmos DB replace_document requires partition key `{pk_path}` in filter_json to prevent cross-partition upsert"
                    )));
                }
                _ => {}
            }
        }

        let pk_header = extract_cosmos_partition_key_header(&doc_obj, &pk_paths)?;

        let _ = self
            .post_document(&db, &coll, &doc_obj, &pk_header, true, &ctx.cancel)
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
                "Cosmos DB document delete is blocked in read-only mode",
            ));
        }
        let db = self.resolve_database(database)?;
        let coll = validate_cosmos_resource_id("container", collection)?.to_string();
        let filter_obj = parse_cosmos_document_object(filter_json)?;
        let empty_filter = filter_obj.is_empty();
        self.enforce_policy(ctx, &db, &coll, DocumentOpKind::DeleteOne, empty_filter)
            .await?;

        let target_id = validate_cosmos_filter_doc_id(&filter_obj)?;
        let pk_paths = self
            .get_or_fetch_partition_key_paths(&db, &coll, &ctx.cancel)
            .await?;
        let pk_header = extract_cosmos_partition_key_header(&filter_obj, &pk_paths)?;

        self.delete_document_by_id(&db, &coll, &target_id, &pk_header, &ctx.cancel)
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
                "Cosmos DB batch insert is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }
        let mutations: Vec<CosmosDocumentMutation> = documents_json
            .iter()
            .map(|doc| CosmosDocumentMutation::Insert {
                document_json: doc.clone(),
                partition_key_json: None,
            })
            .collect();
        let summary = self
            .apply_document_mutations(ctx, database, collection, &mutations)
            .await?;
        Ok(summary.inserted)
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
        let dbs = self.list_all_database_ids(&ctx.cancel).await?;
        let active_db = self.active_database()?;
        let container_count = if let Some(ref db) = active_db {
            self.list_containers_for_db(db, &ctx.cancel)
                .await
                .map(|c| c.len())
                .unwrap_or(0)
        } else {
            0
        };

        let metrics = vec![
            ServerMetricItem {
                key: "api_version".to_string(),
                label: "REST API Version".to_string(),
                value: COSMOS_API_VERSION.to_string(),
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
                key: "database_count".to_string(),
                label: "Databases".to_string(),
                value: dbs.len().to_string(),
                unit: None,
                category: "Storage".to_string(),
            },
            ServerMetricItem {
                key: "container_count".to_string(),
                label: "Active DB Containers".to_string(),
                value: container_count.to_string(),
                unit: None,
                category: "Storage".to_string(),
            },
        ];

        let summary = format!(
            "Azure Cosmos DB • {} databases • {} containers • {}",
            dbs.len(),
            container_count,
            self.opts.auth.mode_label()
        );
        Ok(ServerMetricsSnapshot {
            engine: EngineId::CosmosDb,
            summary,
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }
}
