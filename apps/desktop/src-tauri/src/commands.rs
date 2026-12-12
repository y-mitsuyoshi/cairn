//! Tauri v2 IPC command handlers and testable service implementations.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_core::{
    all_credential_kinds, format_sql, split_statements, AuditOutcome, CairnError, CairnResult,
    CollectionMeta, ColumnSummary, ConnectionConfig, CredentialKind, DataSourceDriver,
    DocumentOpKind, DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext, ExecutionIntent,
    ExportFormat, ExportOptions, HealthStatus, KvCommandOutcome, KvScanPage, KvValueEntry,
    KvValueType, PolicyDecision, QueryResultMeta, RedactedAuditEvent, Redactor,
    RelationalExecutionOutcome, RelationalSchema, SecretString, SqlDialect,
};
use cairn_drivers_nosql::{
    build_prefix_tree, MongoConnectOptions, MongoDriver, PrefixTreeNode, RedisConnectOptions,
    RedisDriver, RedisTopologyConfig,
};
use cairn_drivers_sql::{
    HostKeyVerifier, MysqlConnectOptions, MysqlDriver, PostgresConnectOptions, PostgresDriver,
    SqliteDriver, SshAuth, SshTunnelConfig, SshTunnelHandle, TlsConfig,
};
use cairn_plugin_host::{PluginManifest, SidecarDriver};
use cairn_store::{
    AppSettings, HistoryEntry, HostKeyCheckResult, KnownHostEntry, Store,
    DEFAULT_SCHEMA_CACHE_TTL_SECS, MAX_HISTORY_ENTRIES,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_updater::UpdaterExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::state::{ActiveConnection, AppState};
use crate::updater::{evaluate_update_check_preflight, EffectiveSecurityPolicy, UpdateCheckStatus};

/// Upper bound on inline string exports returned over IPC to prevent host/WebView OOM.
pub const MAX_INLINE_EXPORT_BYTES: usize = 50 * 1024 * 1024;
const DEFAULT_HISTORY_LIMIT: usize = 200;
const SQL_PREVIEW_MAX_CHARS: usize = 160;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    pub message: String,
}

impl From<CairnError> for IpcError {
    fn from(err: CairnError) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.to_string(),
        }
    }
}

/// Offload synchronous `cairn-store` SQLite I/O off Tokio async worker threads.
async fn run_store_blocking<T, F>(store: Store, f: F) -> CairnResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Store) -> CairnResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(move || f(&store))
        .await
        .map_err(|e| CairnError::internal(format!("store worker task failed: {e}")))?
}

/// In-memory `Write` sink enforcing `MAX_INLINE_EXPORT_BYTES` without allocating unbounded RAM.
struct BoundedVecWriter {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl BoundedVecWriter {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }

    fn into_utf8(self) -> CairnResult<String> {
        String::from_utf8(self.buf)
            .map_err(|e| CairnError::internal(format!("export produced invalid UTF-8: {e}")))
    }
}

impl Write for BoundedVecWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next_len = self.buf.len().saturating_add(data.len());
        if next_len > self.max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "export exceeded inline size limit of {} MiB; filter query or narrow columns",
                    self.max_bytes / (1024 * 1024)
                ),
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn redacted_opt(val: &Option<String>) -> &'static str {
    if val.as_deref().is_some_and(|s| !s.is_empty()) {
        "[REDACTED]"
    } else {
        "None"
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConnectInput {
    pub ssh_host: String,
    pub ssh_port: Option<u16>,
    pub username: String,
    pub password: Option<String>,
    pub private_key_pem: Option<String>,
    pub passphrase: Option<String>,
    pub trust_on_first_use: Option<bool>,
}

impl fmt::Debug for SshConnectInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshConnectInput")
            .field("ssh_host", &self.ssh_host)
            .field("ssh_port", &self.ssh_port)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("private_key_pem", &redacted_opt(&self.private_key_pem))
            .field("passphrase", &redacted_opt(&self.passphrase))
            .field("trust_on_first_use", &self.trust_on_first_use)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSqliteRequest {
    /// File path to SQLite DB, or `":memory:"` / omitted for an in-memory database.
    pub file_path: Option<String>,
    pub profile_id: Option<Uuid>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPostgresRequest {
    pub profile_id: Option<Uuid>,
    pub host: String,
    pub port: Option<u16>,
    pub database: String,
    pub username: String,
    pub password: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    pub ssh: Option<SshConnectInput>,
}

impl fmt::Debug for ConnectPostgresRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectPostgresRequest")
            .field("profile_id", &self.profile_id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("ssh", &self.ssh)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectMysqlRequest {
    pub profile_id: Option<Uuid>,
    pub engine: Option<EngineId>,
    pub host: String,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: String,
    pub password: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    pub ssh: Option<SshConnectInput>,
}

impl fmt::Debug for ConnectMysqlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectMysqlRequest")
            .field("profile_id", &self.profile_id)
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("ssh", &self.ssh)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectResponse {
    pub connection_id: Uuid,
    pub profile_id: Uuid,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub health: HealthStatus,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteSqlRequest {
    pub connection_id: Uuid,
    pub sql: String,
    pub confirmed_dangerous: Option<bool>,
    pub request_id: Option<Uuid>,
}

/// Per-statement execution metadata for multi-statement SQL scripts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementResultMeta {
    pub statement_index: usize,
    pub sql_preview: String,
    pub result_id: Option<Uuid>,
    pub columns: Vec<ColumnSummary>,
    pub total_rows: u64,
    pub rows_affected: Option<u64>,
    pub elapsed_ms: u64,
    pub is_result_set: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteSqlResponse {
    pub request_id: Uuid,
    /// Primary/last statement result kept for backward compatibility.
    pub result: QueryResultMeta,
    /// Ordered per-statement results across the entire executed SQL script.
    pub results: Vec<StatementResultMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatSqlResponse {
    pub formatted: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableDdlResponse {
    pub ddl: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetReadOnlyResponse {
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSessionResponse {
    pub content: String,
    pub rows_exported: u64,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertDocumentResponse {
    pub inserted_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModifyDocumentResponse {
    pub modified_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteDocumentResponse {
    pub deleted_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateKvTtlResponse {
    pub applied: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteKvKeysResponse {
    pub deleted_count: u64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectMongodbRequest {
    pub profile_id: Option<Uuid>,
    pub connection_uri: String,
    pub default_database: String,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub prefer_secondary_read: Option<bool>,
    pub default_max_time_ms: Option<u64>,
}

impl fmt::Debug for ConnectMongodbRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectMongodbRequest")
            .field("profile_id", &self.profile_id)
            .field("connection_uri", &Redactor::redact(&self.connection_uri))
            .field("default_database", &self.default_database)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("prefer_secondary_read", &self.prefer_secondary_read)
            .field("default_max_time_ms", &self.default_max_time_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRedisRequest {
    pub profile_id: Option<Uuid>,
    pub engine: Option<EngineId>,
    pub topology: RedisTopologyConfig,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
}

impl fmt::Debug for ConnectRedisRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectRedisRequest")
            .field("profile_id", &self.profile_id)
            .field("engine", &self.engine)
            .field("topology", &self.topology)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteDocumentFindRequest {
    pub connection_id: Uuid,
    pub database: String,
    pub collection: String,
    pub filter_json: String,
    pub projection_json: Option<String>,
    pub sort_json: Option<String>,
    pub limit: Option<u64>,
    pub max_time_ms: Option<u64>,
    #[serde(default)]
    pub confirmed_dangerous: Option<bool>,
    #[serde(default)]
    pub request_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteDocumentAggregateRequest {
    pub connection_id: Uuid,
    pub database: String,
    pub collection: String,
    pub pipeline_json: String,
    pub max_time_ms: Option<u64>,
    #[serde(default)]
    pub confirmed_dangerous: Option<bool>,
    #[serde(default)]
    pub request_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentResultMeta {
    pub session_id: Uuid,
    pub total_items: u64,
    pub elapsed_ms: u64,
    pub request_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KvScanResponse {
    pub page: KvScanPage,
    pub tree: Vec<PrefixTreeNode>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteKvCommandRequest {
    pub connection_id: Uuid,
    pub command: Vec<String>,
    pub confirmed_dangerous: Option<bool>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSpannerSidecarRequest {
    pub profile_id: Option<Uuid>,
    #[serde(default)]
    pub binary_path: Option<String>,
    pub expected_sha256: Option<String>,
    pub project_id: String,
    pub instance_id: String,
    pub database_id: String,
    pub dialect: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub stale_read_secs: Option<u64>,
    pub emulator_host: Option<String>,
}

impl fmt::Debug for ConnectSpannerSidecarRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectSpannerSidecarRequest")
            .field("profile_id", &self.profile_id)
            .field(
                "binary_path",
                &self.binary_path.as_deref().map(Redactor::redact),
            )
            .field("expected_sha256", &self.expected_sha256)
            .field("project_id", &self.project_id)
            .field("instance_id", &self.instance_id)
            .field("database_id", &self.database_id)
            .field("dialect", &self.dialect)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("stale_read_secs", &self.stale_read_secs)
            .field(
                "emulator_host",
                &self.emulator_host.as_deref().map(Redactor::redact),
            )
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProfileRequest {
    pub profile: ConnectionConfig,
    /// Optional DB password stored exclusively in `CredentialProvider` (never in SQLite).
    pub password: Option<String>,
    /// Optional map covering all `CredentialKind` slots (`database_password`, `api_token`,
    /// `ssh_password`, `ssh_private_key`, `ssh_passphrase`, `cloud_credential`).
    #[serde(default)]
    pub secrets: Option<HashMap<CredentialKind, String>>,
}

impl fmt::Debug for SaveProfileRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret_count = self.secrets.as_ref().map_or(0, HashMap::len);
        f.debug_struct("SaveProfileRequest")
            .field("profile", &self.profile)
            .field("password", &redacted_opt(&self.password))
            .field("secrets_count", &secret_count)
            .finish()
    }
}

struct StoreHostKeyVerifier {
    store: Store,
    trust_on_first_use: bool,
}

impl HostKeyVerifier for StoreHostKeyVerifier {
    fn verify_host_key(
        &self,
        host_port: &str,
        key_type: &str,
        sha256_fingerprint: &str,
    ) -> CairnResult<()> {
        match self.store.known_hosts().verify_or_pin(
            host_port,
            key_type,
            sha256_fingerprint,
            self.trust_on_first_use,
        )? {
            HostKeyCheckResult::Trusted | HostKeyCheckResult::NewlyTrusted => Ok(()),
            HostKeyCheckResult::Mismatch { expected, actual } => Err(CairnError::tls(format!(
                "SSH host key mismatch for `{host_port}` (possible MITM): expected {expected}, got {actual}"
            ))),
        }
    }
}

/// Resolve effective `read_only` flag for a connection/operation after applying
/// fail-closed `EffectiveSecurityPolicy` (`enforce_read_only_production`).
async fn resolve_effective_read_only(
    state: &AppState,
    environment: EnvironmentTag,
    requested_read_only: bool,
) -> CairnResult<(bool, EffectiveSecurityPolicy)> {
    let policy = resolve_effective_security_policy_async(state).await?;
    let effective_ro =
        requested_read_only || (policy.enforce_read_only_production && environment.is_production());
    Ok((effective_ro, policy))
}

async fn resolve_effective_security_policy_async(
    state: &AppState,
) -> CairnResult<EffectiveSecurityPolicy> {
    let store = state.store.clone();
    let policy_path_override = state.enterprise_policy_path.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store.settings().get()?;
        let path =
            policy_path_override.unwrap_or_else(crate::updater::default_enterprise_policy_path);
        let enterprise = crate::updater::load_enterprise_policy_fail_closed(&path);
        Ok(EffectiveSecurityPolicy::resolve(
            &settings,
            enterprise.as_ref(),
        ))
    })
    .await
    .map_err(|e| CairnError::internal(format!("security policy worker task failed: {e}")))?
}

fn resolve_sql_dialect(raw: Option<&str>) -> SqlDialect {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("postgres" | "postgresql") => SqlDialect::Postgres,
        Some("mysql" | "maria_db" | "mariadb" | "ti_db" | "tidb") => SqlDialect::Mysql,
        Some("sqlite") => SqlDialect::Sqlite,
        Some("spanner_google_sql" | "cloud_spanner" | "google_sql") => SqlDialect::SpannerGoogleSql,
        _ => SqlDialect::Ansi,
    }
}

fn build_sql_preview(raw_sql: &str) -> String {
    let redacted = Redactor::redact(raw_sql);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let preview: String = chars.by_ref().take(SQL_PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

fn is_empty_json_object(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return true;
    }
    matches!(
        serde_json::from_str::<serde_json::Value>(trimmed),
        Ok(serde_json::Value::Object(map)) if map.is_empty()
    )
}

fn pipeline_has_write_stage(pipeline_json: &str) -> CairnResult<bool> {
    let parsed: serde_json::Value = serde_json::from_str(pipeline_json.trim()).map_err(|e| {
        CairnError::invalid_input(format!("invalid aggregation pipeline JSON: {e}"))
    })?;
    let stages = parsed.as_array().ok_or_else(|| {
        CairnError::invalid_input("MongoDB aggregation pipeline must be a JSON array of stages")
    })?;
    Ok(stages.iter().any(|stage| {
        stage
            .as_object()
            .is_some_and(|obj| obj.contains_key("$out") || obj.contains_key("$merge"))
    }))
}

fn format_host_port(host: &str, port: Option<u16>) -> CairnResult<String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input("SSH host must not be empty"));
    }
    if let Some(p) = port {
        let suffix = format!(":{p}");
        if trimmed.ends_with(&suffix) {
            return Ok(trimmed.to_string());
        }
        return Ok(format!("{trimmed}:{p}"));
    }
    if trimmed.contains(':') {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}:22"))
    }
}

async fn resolve_password(
    state: &AppState,
    profile_id: Uuid,
    inline: Option<String>,
    kind: CredentialKind,
) -> CairnResult<Option<SecretString>> {
    if let Some(pw) = inline.filter(|s| !s.is_empty()) {
        return Ok(Some(SecretString::new(pw)));
    }
    state.credentials.resolve_secret(profile_id, kind).await
}

async fn maybe_open_ssh_tunnel(
    state: &AppState,
    profile_id: Uuid,
    ssh_opt: Option<SshConnectInput>,
    target_host: &str,
    target_port: u16,
) -> CairnResult<Option<SshTunnelHandle>> {
    let Some(ssh) = ssh_opt else {
        return Ok(None);
    };

    let auth = if let Some(key_pem) = resolve_password(
        state,
        profile_id,
        ssh.private_key_pem,
        CredentialKind::SshPrivateKey,
    )
    .await?
    {
        let passphrase = resolve_password(
            state,
            profile_id,
            ssh.passphrase,
            CredentialKind::SshPassphrase,
        )
        .await?;
        SshAuth::PrivateKeyPem {
            key_pem,
            passphrase,
        }
    } else if let Some(pw) =
        resolve_password(state, profile_id, ssh.password, CredentialKind::SshPassword).await?
    {
        SshAuth::Password(pw)
    } else {
        return Err(CairnError::auth_failed(
            "SSH tunnel requires either an SSH private key or password",
        ));
    };

    let verifier: Arc<dyn HostKeyVerifier> = Arc::new(StoreHostKeyVerifier {
        store: state.store.clone(),
        trust_on_first_use: ssh.trust_on_first_use.unwrap_or(false),
    });

    let tunnel = SshTunnelHandle::open(
        SshTunnelConfig {
            ssh_host: ssh.ssh_host,
            ssh_port: ssh.ssh_port.unwrap_or(22),
            username: ssh.username,
            auth,
            target_host: target_host.to_string(),
            target_port,
            connect_timeout: Duration::from_secs(15),
        },
        verifier,
    )
    .await?;

    Ok(Some(tunnel))
}

async fn register_connection(
    state: &AppState,
    profile_id: Uuid,
    environment: EnvironmentTag,
    read_only: bool,
    driver: Arc<dyn DataSourceDriver>,
) -> CairnResult<ConnectResponse> {
    let connection_id = Uuid::new_v4();
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let health = driver.ping(&ctx).await?;
    let engine = driver.engine_id();

    let mut conns = state.connections.write().await;
    conns.insert(
        connection_id,
        ActiveConnection {
            profile_id,
            environment,
            read_only,
            driver,
        },
    );

    Ok(ConnectResponse {
        connection_id,
        profile_id,
        engine,
        environment,
        read_only,
        health,
    })
}

async fn lookup_connection(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<(Arc<dyn DataSourceDriver>, Uuid, EnvironmentTag, bool)> {
    let conns = state.connections.read().await;
    let conn = conns
        .get(&connection_id)
        .ok_or_else(|| CairnError::not_found("connection not found"))?;
    Ok((
        Arc::clone(&conn.driver),
        conn.profile_id,
        conn.environment,
        conn.read_only,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_and_audit_document_policy(
    state: &AppState,
    ctx: &ExecutionContext,
    engine: EngineId,
    database: &str,
    collection: &str,
    operation: DocumentOpKind,
    empty_filter: bool,
    audit_cmd: &str,
) -> CairnResult<()> {
    let decision = state
        .policy
        .evaluate(&ExecutionIntent::DocumentOperation {
            context: ctx.clone(),
            engine,
            database: database.to_string(),
            collection: collection.to_string(),
            operation,
            empty_filter,
        })
        .await?;

    match decision {
        PolicyDecision::Allow => Ok(()),
        PolicyDecision::Deny { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    ctx,
                    engine,
                    audit_cmd,
                    AuditOutcome::Denied,
                    0,
                    None,
                    Some(if ctx.read_only {
                        "READ_ONLY_VIOLATION".to_string()
                    } else {
                        "POLICY_DENIED".to_string()
                    }),
                ))
                .await;
            Err(if ctx.read_only {
                CairnError::read_only_violation(reason)
            } else {
                CairnError::policy_denied(reason)
            })
        }
        PolicyDecision::RequireConfirmation { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    ctx,
                    engine,
                    audit_cmd,
                    AuditOutcome::ConfirmationRequired,
                    0,
                    None,
                    Some("CONFIRMATION_REQUIRED".to_string()),
                ))
                .await;
            Err(CairnError::confirmation_required(reason))
        }
    }
}

async fn evaluate_and_audit_kv_policy(
    state: &AppState,
    ctx: &ExecutionContext,
    engine: EngineId,
    command: &[String],
    audit_cmd: &str,
) -> CairnResult<()> {
    let decision = state
        .policy
        .evaluate(&ExecutionIntent::KeyValueCommand {
            context: ctx.clone(),
            engine,
            command: command.to_vec(),
        })
        .await?;

    match decision {
        PolicyDecision::Allow => Ok(()),
        PolicyDecision::Deny { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    ctx,
                    engine,
                    audit_cmd,
                    AuditOutcome::Denied,
                    0,
                    None,
                    Some(if ctx.read_only {
                        "READ_ONLY_VIOLATION".to_string()
                    } else {
                        "POLICY_DENIED".to_string()
                    }),
                ))
                .await;
            Err(if ctx.read_only {
                CairnError::read_only_violation(reason)
            } else {
                CairnError::policy_denied(reason)
            })
        }
        PolicyDecision::RequireConfirmation { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    ctx,
                    engine,
                    audit_cmd,
                    AuditOutcome::ConfirmationRequired,
                    0,
                    None,
                    Some("CONFIRMATION_REQUIRED".to_string()),
                ))
                .await;
            Err(CairnError::confirmation_required(reason))
        }
    }
}

pub async fn connect_sqlite_impl(
    state: &AppState,
    req: ConnectSqliteRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let spill_dir = Some(state.spill_dir.clone());

    let driver = match req.file_path.as_deref().map(str::trim) {
        None | Some("") | Some(":memory:") => SqliteDriver::open_in_memory(read_only, spill_dir)?,
        Some(path) => SqliteDriver::open_file(path, read_only, spill_dir)?,
    };

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn connect_postgres_impl(
    state: &AppState,
    req: ConnectPostgresRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let port = req.port.unwrap_or(5432);

    let password = resolve_password(
        state,
        profile_id,
        req.password,
        CredentialKind::DatabasePassword,
    )
    .await?;
    let tunnel = maybe_open_ssh_tunnel(state, profile_id, req.ssh, &req.host, port).await?;

    let driver = PostgresDriver::connect(
        PostgresConnectOptions {
            host: req.host,
            port,
            database: req.database,
            username: req.username,
            password,
            read_only,
            tls: req.tls.unwrap_or_default(),
            spill_dir: Some(state.spill_dir.clone()),
        },
        tunnel,
    )
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn connect_mysql_impl(
    state: &AppState,
    req: ConnectMysqlRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let engine = req.engine.unwrap_or(EngineId::Mysql);
    let default_port = if engine == EngineId::TiDb { 4000 } else { 3306 };
    let port = req.port.unwrap_or(default_port);

    let password = resolve_password(
        state,
        profile_id,
        req.password,
        CredentialKind::DatabasePassword,
    )
    .await?;
    let tunnel = maybe_open_ssh_tunnel(state, profile_id, req.ssh, &req.host, port).await?;

    let driver = MysqlDriver::connect(
        MysqlConnectOptions {
            engine,
            host: req.host,
            port,
            database: req.database,
            username: req.username,
            password,
            read_only,
            tls: req.tls.unwrap_or_default(),
            spill_dir: Some(state.spill_dir.clone()),
        },
        tunnel,
    )
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

fn host_target_triples() -> &'static [&'static str] {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => &["x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"],
        ("aarch64", "linux") => &["aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl"],
        ("x86_64", "macos") => &["x86_64-apple-darwin"],
        ("aarch64", "macos") => &["aarch64-apple-darwin"],
        ("x86_64", "windows") => &["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"],
        ("aarch64", "windows") => &["aarch64-pc-windows-msvc"],
        _ => &[],
    }
}

fn find_tripled_sidecar_in_dir(dir: &Path) -> Option<PathBuf> {
    let exe_suffix = std::env::consts::EXE_SUFFIX;
    if let Some(triple) = option_env!("TAURI_ENV_TARGET_TRIPLE") {
        let candidate = dir.join(format!("cairn-plugin-spanner-{triple}{exe_suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for triple in host_target_triples() {
        let candidate = dir.join(format!("cairn-plugin-spanner-{triple}{exe_suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut matches: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    return false;
                };
                if !name.starts_with("cairn-plugin-spanner-") {
                    return false;
                }
                if !exe_suffix.is_empty() {
                    name.ends_with(exe_suffix)
                } else {
                    !name.ends_with(".d") && !name.ends_with(".pdb")
                }
            })
            .collect();
        matches.sort();
        if let Some(first) = matches.into_iter().next() {
            return Some(first);
        }
    }
    None
}

/// Strictly resolve the `cairn-plugin-spanner` sidecar binary path.
///
/// Security boundary:
/// - When `allow_dev_overrides` is `false` (release builds), arbitrary `explicit` `binary_path`
///   values from WebView IPC are strictly rejected with `CairnError::PolicyDenied`, and only
///   the bundled sidecar sibling beside `current_exe()` is permitted (no parent-dir or
///   compile-time `CARGO_MANIFEST_DIR` probing).
pub fn resolve_spanner_sidecar_binary_strict(
    explicit: Option<&str>,
    allow_dev_overrides: bool,
    exe_dir: Option<&Path>,
    manifest_binaries_dir: Option<&Path>,
) -> CairnResult<PathBuf> {
    if let Some(path) = explicit.map(str::trim).filter(|p| !p.is_empty()) {
        if !allow_dev_overrides {
            return Err(CairnError::policy_denied(
                "custom sidecar binary paths from IPC are disabled in release builds; use the bundled cairn-plugin-spanner sidecar",
            ));
        }
        return Ok(PathBuf::from(path));
    }

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let plain_name = format!("cairn-plugin-spanner{exe_suffix}");

    if let Some(dir) = exe_dir {
        let direct = dir.join(&plain_name);
        if direct.is_file() {
            return Ok(direct);
        }

        if let Some(tripled) = find_tripled_sidecar_in_dir(dir) {
            return Ok(tripled);
        }

        if allow_dev_overrides {
            if let Some(parent) = dir.parent() {
                let parent_direct = parent.join(&plain_name);
                if parent_direct.is_file() {
                    return Ok(parent_direct);
                }
                if let Some(parent_tripled) = find_tripled_sidecar_in_dir(parent) {
                    return Ok(parent_tripled);
                }
            }
        }
    }

    if allow_dev_overrides {
        if let Some(binaries_dir) = manifest_binaries_dir {
            if let Some(staged_tripled) = find_tripled_sidecar_in_dir(binaries_dir) {
                return Ok(staged_tripled);
            }
            let staged_plain = binaries_dir.join(&plain_name);
            if staged_plain.is_file() {
                return Ok(staged_plain);
            }
        }
    }

    Err(CairnError::not_found(
        "unable to locate bundled cairn-plugin-spanner sidecar binary",
    ))
}

/// Resolve the `cairn-plugin-spanner` sidecar binary path from explicit override (dev/test only)
/// or standard bundled/development locations.
pub fn resolve_spanner_sidecar_binary_from_dirs(
    explicit: Option<&str>,
    exe_dir: Option<&Path>,
    manifest_binaries_dir: &Path,
) -> CairnResult<PathBuf> {
    resolve_spanner_sidecar_binary_strict(
        explicit,
        cfg!(any(debug_assertions, test)),
        exe_dir,
        Some(manifest_binaries_dir),
    )
}

pub fn resolve_spanner_sidecar_binary(explicit: Option<&str>) -> CairnResult<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    #[cfg(any(debug_assertions, test))]
    let manifest_binaries = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries"));

    #[cfg(not(any(debug_assertions, test)))]
    let manifest_binaries: Option<PathBuf> = None;

    resolve_spanner_sidecar_binary_strict(
        explicit,
        cfg!(any(debug_assertions, test)),
        exe_dir.as_deref(),
        manifest_binaries.as_deref(),
    )
}

/// Percent-encode a URI userinfo component per RFC 3986
/// (`ALPHA / DIGIT / "-" / "." / "_" / "~"` unreserved).
pub fn percent_encode_userinfo(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Encode unreserved-outside bytes in an existing URI userinfo component while preserving
/// already-valid `%XX` percent-encoded triplets (avoiding double-encoding `%40` -> `%2540`).
fn percent_encode_userinfo_preserving_escapes(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push(bytes[i + 1] as char);
            out.push(bytes[i + 2] as char);
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
            i += 1;
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
            i += 1;
        }
    }
    out
}

fn split_uri_authority(uri: &str) -> Option<(&str, &str, &str, &str)> {
    let sep_idx = uri.find("://")?;
    let scheme = &uri[..sep_idx];
    let scheme_prefix = &uri[..sep_idx + 3];
    let after_scheme = &uri[sep_idx + 3..];
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    let rest = &after_scheme[auth_end..];
    Some((scheme, scheme_prefix, authority, rest))
}

fn uri_has_password(uri: &str) -> bool {
    let Some((_scheme, _prefix, authority, _rest)) = split_uri_authority(uri) else {
        return false;
    };
    let Some(at_pos) = authority.rfind('@') else {
        return false;
    };
    let userinfo = &authority[..at_pos];
    matches!(userinfo.find(':'), Some(colon_pos) if !userinfo[colon_pos + 1..].is_empty())
}

/// Inject percent-encoded credentials into a URI if its authority does not already
/// specify a non-empty password.
pub fn inject_uri_credentials(uri: &str, username: Option<&str>, password: Option<&str>) -> String {
    let Some((scheme, scheme_prefix, authority, rest)) = split_uri_authority(uri) else {
        return uri.to_string();
    };
    let Some(pass) = password.filter(|p| !p.is_empty()) else {
        return uri.to_string();
    };

    let (existing_user, host_part) = if let Some(at_pos) = authority.rfind('@') {
        let userinfo = &authority[..at_pos];
        let host = &authority[at_pos + 1..];
        if let Some(colon_pos) = userinfo.find(':') {
            let existing_pass = &userinfo[colon_pos + 1..];
            if !existing_pass.is_empty() {
                return uri.to_string();
            }
            let u = &userinfo[..colon_pos];
            (if u.is_empty() { None } else { Some(u) }, host)
        } else {
            (
                if userinfo.is_empty() {
                    None
                } else {
                    Some(userinfo)
                },
                host,
            )
        }
    } else {
        (None, authority)
    };

    let encoded_user = existing_user
        .map(percent_encode_userinfo_preserving_escapes)
        .or_else(|| {
            username
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(percent_encode_userinfo)
        });
    let encoded_pass = percent_encode_userinfo(pass);
    let is_redis_scheme =
        scheme.eq_ignore_ascii_case("redis") || scheme.eq_ignore_ascii_case("rediss");

    match encoded_user {
        Some(user) => format!("{scheme_prefix}{user}:{encoded_pass}@{host_part}{rest}"),
        None if is_redis_scheme => format!("{scheme_prefix}:{encoded_pass}@{host_part}{rest}"),
        None => uri.to_string(),
    }
}

pub async fn connect_spanner_sidecar_impl(
    state: &AppState,
    req: ConnectSpannerSidecarRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, effective_policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_emulator = req
        .emulator_host
        .as_deref()
        .is_some_and(|h| !h.trim().is_empty());
    if effective_policy.air_gapped && !is_emulator {
        return Err(CairnError::policy_denied(
            "Air-Gapped mode blocks launching external-network sidecar plugin `cairn-plugin-spanner`",
        ));
    }
    let binary_path = resolve_spanner_sidecar_binary(req.binary_path.as_deref())?;

    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path,
        expected_sha256: req.expected_sha256,
        engine: EngineId::CloudSpanner,
        requires_external_network: !is_emulator,
    };

    let core_dialect = match req.dialect.as_deref() {
        Some("postgres") => SqlDialect::Postgres,
        _ => SqlDialect::SpannerGoogleSql,
    };

    let driver = SidecarDriver::spawn_and_connect(
        manifest,
        effective_policy.air_gapped,
        serde_json::json!({
            "projectId": req.project_id,
            "instanceId": req.instance_id,
            "databaseId": req.database_id,
            "dialect": req.dialect.unwrap_or_else(|| "google_sql".to_string()),
            "readOnly": read_only,
            "staleReadSecs": req.stale_read_secs,
            "emulatorHost": req.emulator_host,
        }),
        core_dialect,
        Some(state.spill_dir.clone()),
    )
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn disconnect_source_impl(state: &AppState, connection_id: Uuid) -> CairnResult<()> {
    let cancelled_req_ids = state.cleanup_connection_resources(connection_id).await;
    let removed = {
        let mut conns = state.connections.write().await;
        conns.remove(&connection_id)
    };
    if let Some(conn) = removed {
        for req_id in cancelled_req_ids {
            if let Some(rel) = conn.driver.relational() {
                let _ = rel.cancel_query(req_id).await;
            }
            if let Some(doc) = conn.driver.document() {
                let _ = doc.cancel_operation(req_id).await;
            }
        }
        conn.driver.disconnect().await?;
    }
    Ok(())
}

pub async fn introspect_schema_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<RelationalSchema> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;

    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let schema = rel.introspect_schema(&ctx).await?;
    let schema_for_cache = schema.clone();
    let _ = run_store_blocking(state.store.clone(), move |store| {
        store
            .schema_cache()
            .put(profile_id, &schema_for_cache, DEFAULT_SCHEMA_CACHE_TTL_SECS)
    })
    .await;
    Ok(schema)
}

pub async fn introspect_sqlite_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<RelationalSchema> {
    introspect_schema_impl(state, connection_id).await
}

pub fn get_cached_schema_impl(
    state: &AppState,
    profile_id: Uuid,
) -> CairnResult<Option<RelationalSchema>> {
    state.store.schema_cache().get_fresh(profile_id)
}

pub async fn invalidate_schema_cache_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<()> {
    let (_driver, profile_id, _env, _ro) = lookup_connection(state, connection_id).await?;
    run_store_blocking(state.store.clone(), move |store| {
        store.schema_cache().invalidate(profile_id)
    })
    .await
}

pub async fn get_table_ddl_impl(
    state: &AppState,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
) -> CairnResult<TableDdlResponse> {
    let trimmed_table = table.trim();
    if trimmed_table.is_empty() {
        return Err(CairnError::invalid_input("table name must not be empty"));
    }
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let ddl = rel
        .get_table_ddl(&ctx, namespace.as_deref(), trimmed_table)
        .await?;
    Ok(TableDdlResponse { ddl })
}

pub async fn ping_connection_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<HealthStatus> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    driver.ping(&ctx).await
}

pub async fn set_connection_read_only_impl(
    state: &AppState,
    connection_id: Uuid,
    read_only: bool,
) -> CairnResult<SetReadOnlyResponse> {
    let (driver, _profile_id, environment, current_read_only) =
        lookup_connection(state, connection_id).await?;
    let policy = resolve_effective_security_policy_async(state).await?;

    if policy.enforce_read_only_production && environment.is_production() && !read_only {
        return Err(CairnError::policy_denied(
            "Enterprise security policy enforces Read-Only mode on Production connections",
        ));
    }

    if let Some(rel) = driver.relational() {
        match rel.set_read_only(read_only).await {
            Ok(()) => {}
            Err(CairnError::Unsupported(_)) if read_only => {
                // Tightening to read-only is still enforced at the PreExecutionPolicy layer.
            }
            Err(err) => return Err(err),
        }
    } else if current_read_only && !read_only {
        return Err(CairnError::unsupported(
            "reconnecting is required to disable read-only mode for this driver",
        ));
    }

    let mut conns = state.connections.write().await;
    let conn = conns
        .get_mut(&connection_id)
        .ok_or_else(|| CairnError::not_found("connection not found"))?;
    conn.read_only = read_only;

    Ok(SetReadOnlyResponse { read_only })
}

pub async fn save_profile_impl(state: &AppState, req: SaveProfileRequest) -> CairnResult<()> {
    let profile_id = req.profile.profile_id;
    let profile = req.profile;
    run_store_blocking(state.store.clone(), move |store| {
        store.profiles().upsert(&profile)
    })
    .await?;

    if let Some(pw) = req.password.filter(|s| !s.is_empty()) {
        state
            .credentials
            .store_secret(
                profile_id,
                CredentialKind::DatabasePassword,
                SecretString::new(pw),
            )
            .await?;
    }

    if let Some(secrets_map) = req.secrets {
        for &kind in all_credential_kinds() {
            if let Some(secret_val) = secrets_map.get(&kind).filter(|s| !s.is_empty()) {
                state
                    .credentials
                    .store_secret(profile_id, kind, SecretString::new(secret_val.clone()))
                    .await?;
            }
        }
    }

    Ok(())
}

pub fn list_profiles_impl(state: &AppState) -> CairnResult<Vec<ConnectionConfig>> {
    state.store.profiles().list()
}

pub async fn delete_profile_impl(state: &AppState, profile_id: Uuid) -> CairnResult<bool> {
    for &kind in all_credential_kinds() {
        let _ = state.credentials.delete_secret(profile_id, kind).await;
    }
    run_store_blocking(state.store.clone(), move |store| {
        let _ = store.schema_cache().invalidate(profile_id);
        store.profiles().delete(profile_id)
    })
    .await
}

pub fn get_app_settings_impl(state: &AppState) -> CairnResult<AppSettings> {
    state.store.settings().get()
}

pub fn update_app_settings_impl(state: &AppState, settings: AppSettings) -> CairnResult<()> {
    state.store.settings().set(&settings)
}

pub fn get_effective_security_policy_impl(
    state: &AppState,
) -> CairnResult<EffectiveSecurityPolicy> {
    state.resolve_effective_security_policy()
}

pub fn check_for_updates_preflight_impl(
    state: &AppState,
    updater_pubkey: Option<&str>,
    current_version: &str,
) -> CairnResult<UpdateCheckStatus> {
    let effective = state.resolve_effective_security_policy()?;
    if let Err(blocked) =
        evaluate_update_check_preflight(&effective, updater_pubkey, current_version)
    {
        return Ok(blocked);
    }

    if !state.is_updater_registered() {
        return Ok(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Restart cairn to initialize the signed updater after exiting Air-Gapped mode"
                .to_string(),
            air_gapped: effective.air_gapped,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        });
    }

    Ok(UpdateCheckStatus {
        allowed: true,
        update_available: false,
        current_version: current_version.to_string(),
        latest_version: None,
        reason: "Signed updater preflight passed".to_string(),
        air_gapped: effective.air_gapped,
        managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
        require_signed_version: effective.require_signed_version,
    })
}

pub fn format_sql_command_impl(sql: &str, dialect: Option<&str>) -> FormatSqlResponse {
    let resolved = resolve_sql_dialect(dialect);
    FormatSqlResponse {
        formatted: format_sql(sql, resolved),
    }
}

pub async fn explain_sql_impl(
    state: &AppState,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExecuteSqlResponse> {
    let (driver, _profile_id, _environment, _read_only) =
        lookup_connection(state, connection_id).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let dialect = rel.dialect();

    let statements = split_statements(&sql, dialect);
    if statements.is_empty() {
        return Err(CairnError::invalid_input(
            "EXPLAIN input contains no executable SQL statement",
        ));
    }
    if statements.len() > 1 {
        return Err(CairnError::invalid_input(
            "EXPLAIN supports a single SQL statement at a time",
        ));
    }

    let target_sql = &statements[0].raw_slice;
    let use_analyze = analyze.unwrap_or(false);
    let explain_sql = match dialect {
        SqlDialect::Sqlite => format!("EXPLAIN QUERY PLAN {target_sql}"),
        SqlDialect::Postgres => {
            if use_analyze {
                format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT TEXT) {target_sql}")
            } else {
                format!("EXPLAIN (FORMAT TEXT) {target_sql}")
            }
        }
        SqlDialect::Mysql => {
            if use_analyze {
                format!("EXPLAIN ANALYZE {target_sql}")
            } else {
                format!("EXPLAIN {target_sql}")
            }
        }
        SqlDialect::SpannerGoogleSql | SqlDialect::Ansi => format!("EXPLAIN {target_sql}"),
    };

    execute_sql_impl(
        state,
        ExecuteSqlRequest {
            connection_id,
            sql: explain_sql,
            confirmed_dangerous,
            request_id,
        },
    )
    .await
}

pub async fn execute_sql_impl(
    state: &AppState,
    req: ExecuteSqlRequest,
) -> CairnResult<ExecuteSqlResponse> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, req.connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;

    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
    let dialect: SqlDialect = rel.dialect();

    let statements = split_statements(&req.sql, dialect);
    if statements.is_empty() {
        return Err(CairnError::invalid_input(
            "SQL input contains no executable statements",
        ));
    }

    let request_id = req.request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = request_id;

    let decision = state
        .policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: ctx.clone(),
            engine,
            sql: req.sql.clone(),
            statements: statements.clone(),
        })
        .await?;

    match decision {
        PolicyDecision::Allow => {}
        PolicyDecision::Deny { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::Denied,
                    0,
                    None,
                    Some(if read_only {
                        "READ_ONLY_VIOLATION".to_string()
                    } else {
                        "POLICY_DENIED".to_string()
                    }),
                ))
                .await;
            return Err(if read_only {
                CairnError::read_only_violation(reason)
            } else {
                CairnError::policy_denied(reason)
            });
        }
        PolicyDecision::RequireConfirmation { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::ConfirmationRequired,
                    0,
                    None,
                    Some("CONFIRMATION_REQUIRED".to_string()),
                ))
                .await;
            return Err(CairnError::confirmation_required(reason));
        }
    }

    state
        .register_cancel(request_id, req.connection_id, cancel_token)
        .await;

    let mut total_elapsed_ms: u64 = 0;
    let mut created_session_ids: Vec<Uuid> = Vec::new();
    let mut stmt_results: Vec<StatementResultMeta> = Vec::with_capacity(statements.len());
    let mut last_meta: Option<QueryResultMeta> = None;

    let exec_result: CairnResult<(QueryResultMeta, Vec<StatementResultMeta>)> = async {
        for (statement_index, stmt) in statements.iter().enumerate() {
            let outcome = rel.execute_query(&ctx, &stmt.raw_slice).await?;
            let sql_preview = build_sql_preview(&stmt.raw_slice);

            match outcome {
                RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                } => {
                    total_elapsed_ms = total_elapsed_ms.saturating_add(elapsed_ms);
                    let total_rows = handle.total_rows;
                    let session_id = state
                        .register_arrow_session(req.connection_id, handle)
                        .await;
                    created_session_ids.push(session_id);

                    stmt_results.push(StatementResultMeta {
                        statement_index,
                        sql_preview,
                        result_id: Some(session_id),
                        columns: columns.clone(),
                        total_rows,
                        rows_affected: None,
                        elapsed_ms,
                        is_result_set: true,
                    });

                    last_meta = Some(QueryResultMeta {
                        session_id: Some(session_id),
                        columns,
                        total_rows,
                        rows_affected: None,
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: true,
                    });
                }
                RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                } => {
                    total_elapsed_ms = total_elapsed_ms.saturating_add(elapsed_ms);

                    stmt_results.push(StatementResultMeta {
                        statement_index,
                        sql_preview,
                        result_id: None,
                        columns: Vec::new(),
                        total_rows: 0,
                        rows_affected: Some(rows_affected),
                        elapsed_ms,
                        is_result_set: false,
                    });

                    last_meta = Some(QueryResultMeta {
                        session_id: None,
                        columns: Vec::new(),
                        total_rows: 0,
                        rows_affected: Some(rows_affected),
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: false,
                    });
                }
            }
        }
        let primary =
            last_meta.ok_or_else(|| CairnError::internal("no statement produced a result"))?;
        Ok((primary, stmt_results))
    }
    .await;

    state.remove_cancel(request_id).await;

    match exec_result {
        Ok((meta, results)) => {
            let rows_for_audit = if meta.is_result_set {
                Some(meta.total_rows)
            } else {
                meta.rows_affected
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::Succeeded,
                    meta.elapsed_ms,
                    rows_for_audit,
                    None,
                ))
                .await;
            Ok(ExecuteSqlResponse {
                request_id,
                result: meta,
                results,
            })
        }
        Err(err) => {
            // Roll back any spill files created by earlier statements in the failed/cancelled script.
            for sid in created_session_ids {
                state.remove_arrow_session(sid).await;
            }
            let audit_outcome = if matches!(err, CairnError::Cancelled) {
                AuditOutcome::Cancelled
            } else {
                AuditOutcome::Failed
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    audit_outcome,
                    total_elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn fetch_arrow_page_impl(
    state: &AppState,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> CairnResult<Vec<u8>> {
    let handle = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&session_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("result session not found"))?
    };

    tokio::task::spawn_blocking(move || handle.read_slice_ipc(offset, limit))
        .await
        .map_err(|e| CairnError::internal(format!("arrow slice read task failed: {e}")))?
}

pub async fn export_result_session_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
) -> CairnResult<ExportSessionResponse> {
    let handle = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("result session not found"))?
    };

    let opts = ExportOptions {
        table_name,
        dialect: dialect.as_deref().map(|d| resolve_sql_dialect(Some(d))),
        csv_formula_guard: csv_formula_guard.unwrap_or(false),
    };
    let cancel = CancellationToken::new();

    tokio::task::spawn_blocking(move || {
        let mut writer = BoundedVecWriter::new(MAX_INLINE_EXPORT_BYTES);
        let summary = handle.export_to_writer(format, &opts, &mut writer, &cancel)?;
        let content = writer.into_utf8()?;
        Ok(ExportSessionResponse {
            content,
            rows_exported: summary.rows_exported,
            bytes_written: summary.bytes_written,
        })
    })
    .await
    .map_err(|e| CairnError::internal(format!("arrow export task failed: {e}")))?
}

pub async fn export_ndjson_session_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
) -> CairnResult<ExportSessionResponse> {
    let handle = {
        let sessions = state.ndjson_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("document result session not found"))?
    };

    let cancel = CancellationToken::new();

    tokio::task::spawn_blocking(move || {
        let mut writer = BoundedVecWriter::new(MAX_INLINE_EXPORT_BYTES);
        let summary = handle.export_to_writer(format, &mut writer, &cancel)?;
        let content = writer.into_utf8()?;
        Ok(ExportSessionResponse {
            content,
            rows_exported: summary.rows_exported,
            bytes_written: summary.bytes_written,
        })
    })
    .await
    .map_err(|e| CairnError::internal(format!("ndjson export task failed: {e}")))?
}

pub async fn cancel_query_impl(state: &AppState, request_id: Uuid) -> CairnResult<()> {
    let token = {
        let cancels = state.active_cancels.read().await;
        cancels.get(&request_id).cloned()
    };
    if let Some(tok) = token {
        tok.cancel();
    }

    let owner_conn_id = {
        let owners = state.cancel_owners.read().await;
        owners.get(&request_id).copied()
    };

    if let Some(conn_id) = owner_conn_id {
        let driver_opt = {
            let conns = state.connections.read().await;
            conns.get(&conn_id).map(|c| Arc::clone(&c.driver))
        };
        if let Some(driver) = driver_opt {
            if let Some(rel) = driver.relational() {
                let _ = rel.cancel_query(request_id).await;
            }
            if let Some(doc) = driver.document() {
                let _ = doc.cancel_operation(request_id).await;
            }
        }
    }

    Ok(())
}

pub async fn close_result_session_impl(state: &AppState, session_id: Uuid) -> CairnResult<()> {
    state.remove_arrow_session(session_id).await;
    Ok(())
}

pub async fn list_query_history_impl(
    state: &AppState,
    profile_id: Option<Uuid>,
    search: Option<String>,
    limit: Option<usize>,
) -> CairnResult<Vec<HistoryEntry>> {
    let clamped_limit = limit
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_ENTRIES);
    run_store_blocking(state.store.clone(), move |store| {
        store
            .history()
            .list_filtered(profile_id, search.as_deref(), clamped_limit)
    })
    .await
}

pub async fn clear_query_history_impl(
    state: &AppState,
    profile_id: Option<Uuid>,
) -> CairnResult<()> {
    run_store_blocking(state.store.clone(), move |store| match profile_id {
        Some(pid) => {
            let _ = store.history().clear_for_profile(pid)?;
            Ok(())
        }
        None => store.history().clear(),
    })
    .await
}

pub async fn list_known_hosts_impl(state: &AppState) -> CairnResult<Vec<KnownHostEntry>> {
    run_store_blocking(state.store.clone(), |store| store.known_hosts().list()).await
}

pub async fn trust_known_host_impl(
    state: &AppState,
    host: String,
    port: Option<u16>,
    key_type: Option<String>,
    fingerprint: String,
) -> CairnResult<KnownHostEntry> {
    let host_port = format_host_port(&host, port)?;
    let fp = fingerprint.trim().to_string();
    if fp.is_empty() {
        return Err(CairnError::invalid_input(
            "SSH host key fingerprint must not be empty",
        ));
    }
    let kt = key_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ssh-ed25519")
        .to_string();
    run_store_blocking(state.store.clone(), move |store| {
        store.known_hosts().upsert(&host_port, &kt, &fp)
    })
    .await
}

pub async fn remove_known_host_impl(
    state: &AppState,
    host: String,
    port: Option<u16>,
) -> CairnResult<bool> {
    let host_port = format_host_port(&host, port)?;
    run_store_blocking(state.store.clone(), move |store| {
        store.known_hosts().remove(&host_port)
    })
    .await
}

pub async fn connect_mongodb_impl(
    state: &AppState,
    req: ConnectMongodbRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let connection_uri = if let Some(pid) = req
        .profile_id
        .filter(|_| !uri_has_password(&req.connection_uri))
    {
        let profile_user = run_store_blocking(state.store.clone(), move |store| {
            Ok(store.profiles().get(pid)?.and_then(|p| p.username))
        })
        .await?;
        let secret = state
            .credentials
            .resolve_secret(pid, CredentialKind::DatabasePassword)
            .await?;
        let pw_opt = secret
            .as_ref()
            .map(|s| s.expose())
            .filter(|s| !s.is_empty());
        inject_uri_credentials(&req.connection_uri, profile_user.as_deref(), pw_opt)
    } else {
        req.connection_uri
    };

    let driver = MongoDriver::connect(MongoConnectOptions {
        connection_uri,
        default_database: req.default_database,
        read_only,
        prefer_secondary_read: req.prefer_secondary_read.unwrap_or(false),
        default_max_time_ms: req.default_max_time_ms,
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn list_document_databases_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<Vec<String>> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    doc_driver.list_databases(&ctx).await
}

pub async fn list_collections_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<Vec<CollectionMeta>> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    doc_driver.list_collections(&ctx).await
}

pub async fn execute_document_find_impl(
    state: &AppState,
    req: ExecuteDocumentFindRequest,
) -> CairnResult<DocumentResultMeta> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, req.connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let request_id = req.request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = request_id;

    let audit_cmd = format!(
        "db.{}.{}.find({})",
        req.database, req.collection, req.filter_json
    );
    let empty_filter = is_empty_json_object(&req.filter_json);

    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &req.database,
        &req.collection,
        DocumentOpKind::Find,
        empty_filter,
        &audit_cmd,
    )
    .await?;

    state
        .register_cancel(request_id, req.connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let outcome_res = doc_driver
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: req.database,
                collection: req.collection,
                filter_json: req.filter_json,
                projection_json: req.projection_json,
                sort_json: req.sort_json,
                limit: req.limit,
                max_time_ms: req.max_time_ms,
            },
        )
        .await;
    state.remove_cancel(request_id).await;

    match outcome_res {
        Ok(outcome) => {
            let total_items = outcome.handle.total_items;
            let session_id = state
                .register_ndjson_session(req.connection_id, outcome.handle)
                .await;
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    outcome.elapsed_ms,
                    Some(total_items),
                    None,
                ))
                .await;
            Ok(DocumentResultMeta {
                session_id,
                total_items,
                elapsed_ms: outcome.elapsed_ms,
                request_id,
            })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let outcome = if matches!(err, CairnError::Cancelled) {
                AuditOutcome::Cancelled
            } else {
                AuditOutcome::Failed
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    outcome,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn execute_document_aggregate_impl(
    state: &AppState,
    req: ExecuteDocumentAggregateRequest,
) -> CairnResult<DocumentResultMeta> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, req.connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let has_write_stage = pipeline_has_write_stage(&req.pipeline_json)?;
    let op_kind = if has_write_stage {
        DocumentOpKind::AggregateWithWriteStage
    } else {
        DocumentOpKind::AggregateReadOnly
    };

    let request_id = req.request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = request_id;

    let audit_cmd = format!(
        "db.{}.{}.aggregate({})",
        req.database, req.collection, req.pipeline_json
    );
    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &req.database,
        &req.collection,
        op_kind,
        false,
        &audit_cmd,
    )
    .await?;

    state
        .register_cancel(request_id, req.connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let outcome_res = doc_driver
        .execute_aggregate(
            &ctx,
            &req.database,
            &req.collection,
            &req.pipeline_json,
            req.max_time_ms,
        )
        .await;
    state.remove_cancel(request_id).await;

    match outcome_res {
        Ok(outcome) => {
            let total_items = outcome.handle.total_items;
            let session_id = state
                .register_ndjson_session(req.connection_id, outcome.handle)
                .await;
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    outcome.elapsed_ms,
                    Some(total_items),
                    None,
                ))
                .await;
            Ok(DocumentResultMeta {
                session_id,
                total_items,
                elapsed_ms: outcome.elapsed_ms,
                request_id,
            })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let outcome = if matches!(err, CairnError::Cancelled) {
                AuditOutcome::Cancelled
            } else {
                AuditOutcome::Failed
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    outcome,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn insert_document_impl(
    state: &AppState,
    connection_id: Uuid,
    database: String,
    collection: String,
    document_json: String,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<InsertDocumentResponse> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let audit_cmd = format!("db.{database}.{collection}.insertOne({document_json})");

    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &database,
        &collection,
        DocumentOpKind::Insert,
        false,
        &audit_cmd,
    )
    .await?;

    let started = Instant::now();
    match doc_driver
        .insert_document(&ctx, &database, &collection, &document_json)
        .await
    {
        Ok(inserted_id) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(1),
                    None,
                ))
                .await;
            Ok(InsertDocumentResponse { inserted_id })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn replace_document_impl(
    state: &AppState,
    connection_id: Uuid,
    database: String,
    collection: String,
    filter_json: String,
    replacement_json: String,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<ModifyDocumentResponse> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let empty_filter = is_empty_json_object(&filter_json);
    let audit_cmd = format!("db.{database}.{collection}.replaceOne({filter_json})");

    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &database,
        &collection,
        DocumentOpKind::ReplaceOne,
        empty_filter,
        &audit_cmd,
    )
    .await?;

    let started = Instant::now();
    match doc_driver
        .replace_document(
            &ctx,
            &database,
            &collection,
            &filter_json,
            &replacement_json,
        )
        .await
    {
        Ok(modified_count) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(modified_count),
                    None,
                ))
                .await;
            Ok(ModifyDocumentResponse { modified_count })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn delete_document_impl(
    state: &AppState,
    connection_id: Uuid,
    database: String,
    collection: String,
    filter_json: String,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<DeleteDocumentResponse> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let empty_filter = is_empty_json_object(&filter_json);
    let op = if empty_filter {
        DocumentOpKind::DeleteMany
    } else {
        DocumentOpKind::DeleteOne
    };
    let audit_cmd = format!("db.{database}.{collection}.deleteOne({filter_json})");

    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &database,
        &collection,
        op,
        empty_filter,
        &audit_cmd,
    )
    .await?;

    let started = Instant::now();
    match doc_driver
        .delete_document(&ctx, &database, &collection, &filter_json)
        .await
    {
        Ok(deleted_count) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(deleted_count),
                    None,
                ))
                .await;
            Ok(DeleteDocumentResponse { deleted_count })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn fetch_ndjson_page_impl(
    state: &AppState,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> CairnResult<Vec<u8>> {
    let handle = {
        let sessions = state.ndjson_sessions.read().await;
        sessions
            .get(&session_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("document result session not found"))?
    };
    tokio::task::spawn_blocking(move || handle.read_slice_bytes(offset, limit))
        .await
        .map_err(|e| CairnError::internal(format!("ndjson slice task failed: {e}")))?
}

pub async fn close_ndjson_session_impl(state: &AppState, session_id: Uuid) -> CairnResult<()> {
    state.remove_ndjson_session(session_id).await;
    Ok(())
}

pub async fn connect_redis_impl(
    state: &AppState,
    req: ConnectRedisRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let mut topology = req.topology;
    if let Some(pid) = req.profile_id {
        let needs_password = match &topology {
            RedisTopologyConfig::Standalone { url } => !uri_has_password(url),
            RedisTopologyConfig::Cluster { nodes } => {
                nodes.iter().any(|node| !uri_has_password(node))
            }
            RedisTopologyConfig::Sentinel { password, .. } => {
                password.as_deref().is_none_or(str::is_empty)
            }
        };
        let needs_profile_user = match &topology {
            RedisTopologyConfig::Standalone { url } => !uri_has_password(url),
            RedisTopologyConfig::Cluster { nodes } => {
                nodes.iter().any(|node| !uri_has_password(node))
            }
            RedisTopologyConfig::Sentinel { username, .. } => {
                username.as_deref().map(str::trim).is_none_or(str::is_empty)
            }
        };

        let profile_user = if needs_profile_user {
            run_store_blocking(state.store.clone(), move |store| {
                Ok(store.profiles().get(pid)?.and_then(|p| p.username))
            })
            .await?
        } else {
            None
        };
        let secret = if needs_password {
            state
                .credentials
                .resolve_secret(pid, CredentialKind::DatabasePassword)
                .await?
        } else {
            None
        };
        let pw_opt = secret
            .as_ref()
            .map(|s| s.expose())
            .filter(|s| !s.is_empty());

        match &mut topology {
            RedisTopologyConfig::Standalone { url } => {
                *url = inject_uri_credentials(url, profile_user.as_deref(), pw_opt);
            }
            RedisTopologyConfig::Cluster { nodes } => {
                for node in nodes.iter_mut() {
                    *node = inject_uri_credentials(node, profile_user.as_deref(), pw_opt);
                }
            }
            RedisTopologyConfig::Sentinel {
                username, password, ..
            } => {
                if username.as_deref().map(str::trim).is_none_or(str::is_empty) {
                    if let Some(pu) = profile_user.filter(|u| !u.trim().is_empty()) {
                        *username = Some(pu);
                    }
                }
                if password.as_deref().is_none_or(str::is_empty) {
                    if let Some(pw) = pw_opt {
                        *password = Some(pw.to_string());
                    }
                }
            }
        }
    }

    let driver = RedisDriver::connect(RedisConnectOptions {
        engine: req.engine.unwrap_or(EngineId::Redis),
        topology,
        read_only,
    })
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn scan_kv_keys_impl(
    state: &AppState,
    connection_id: Uuid,
    cursor: u64,
    pattern: Option<String>,
    count: u32,
    delimiter: Option<String>,
) -> CairnResult<KvScanResponse> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let page = kv
        .scan_keys(&ctx, cursor, pattern.as_deref(), count)
        .await?;
    let key_names: Vec<String> = page.keys.iter().map(|k| k.key.clone()).collect();
    let tree = build_prefix_tree(&key_names, delimiter.as_deref().unwrap_or(":"));
    Ok(KvScanResponse { page, tree })
}

pub async fn get_kv_value_impl(
    state: &AppState,
    connection_id: Uuid,
    key: String,
) -> CairnResult<KvValueEntry> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    kv.get_value(&ctx, &key).await
}

#[allow(clippy::too_many_arguments)]
pub async fn set_kv_value_impl(
    state: &AppState,
    connection_id: Uuid,
    key: String,
    value_type: KvValueType,
    value_json: String,
    ttl_seconds: Option<i64>,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<()> {
    if key.trim().is_empty() {
        return Err(CairnError::invalid_input(
            "Redis/Valkey key must not be empty",
        ));
    }
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let verb = match value_type {
        KvValueType::String | KvValueType::Unknown => "SET",
        KvValueType::Hash => "HSET",
        KvValueType::List => "RPUSH",
        KvValueType::Set => "SADD",
        KvValueType::ZSet => "ZADD",
        KvValueType::Stream => "XADD",
    };
    let policy_cmd = vec![verb.to_string(), key.clone()];
    let audit_cmd = format!("{verb} {key}");

    evaluate_and_audit_kv_policy(state, &ctx, engine, &policy_cmd, &audit_cmd).await?;

    let started = Instant::now();
    match kv
        .set_value(&ctx, &key, value_type, &value_json, ttl_seconds)
        .await
    {
        Ok(()) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(1),
                    None,
                ))
                .await;
            Ok(())
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn update_kv_ttl_impl(
    state: &AppState,
    connection_id: Uuid,
    key: String,
    ttl_seconds: Option<i64>,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<UpdateKvTtlResponse> {
    if key.trim().is_empty() {
        return Err(CairnError::invalid_input(
            "Redis/Valkey key must not be empty",
        ));
    }
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let (policy_cmd, audit_cmd) = match ttl_seconds {
        Some(secs) if secs >= 0 => (
            vec!["EXPIRE".to_string(), key.clone(), secs.to_string()],
            format!("EXPIRE {key} {secs}"),
        ),
        _ => (
            vec!["PERSIST".to_string(), key.clone()],
            format!("PERSIST {key}"),
        ),
    };

    evaluate_and_audit_kv_policy(state, &ctx, engine, &policy_cmd, &audit_cmd).await?;

    let started = Instant::now();
    match kv.update_ttl(&ctx, &key, ttl_seconds).await {
        Ok(applied) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(u64::from(applied)),
                    None,
                ))
                .await;
            Ok(UpdateKvTtlResponse { applied })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn delete_kv_keys_impl(
    state: &AppState,
    connection_id: Uuid,
    keys: Vec<String>,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<DeleteKvKeysResponse> {
    if keys.is_empty() {
        return Err(CairnError::invalid_input(
            "at least one key is required for deletion",
        ));
    }
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let mut policy_cmd = Vec::with_capacity(keys.len() + 1);
    policy_cmd.push("DEL".to_string());
    policy_cmd.extend(keys.iter().cloned());
    let audit_cmd = policy_cmd.join(" ");

    evaluate_and_audit_kv_policy(state, &ctx, engine, &policy_cmd, &audit_cmd).await?;

    let started = Instant::now();
    match kv.delete_keys(&ctx, &keys).await {
        Ok(deleted_count) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(deleted_count),
                    None,
                ))
                .await;
            Ok(DeleteKvKeysResponse { deleted_count })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Failed,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn execute_kv_command_impl(
    state: &AppState,
    req: ExecuteKvCommandRequest,
) -> CairnResult<KvCommandOutcome> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, req.connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let engine = driver.engine_id();

    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false));
    let raw_cmd = req.command.join(" ");

    evaluate_and_audit_kv_policy(state, &ctx, engine, &req.command, &raw_cmd).await?;

    let started = Instant::now();
    match kv.execute_command(&ctx, &req.command).await {
        Ok(outcome) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &raw_cmd,
                    AuditOutcome::Succeeded,
                    outcome.elapsed_ms,
                    None,
                    None,
                ))
                .await;
            Ok(outcome)
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let outcome = if matches!(err, CairnError::Cancelled) {
                AuditOutcome::Cancelled
            } else {
                AuditOutcome::Failed
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &raw_cmd,
                    outcome,
                    elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn connect_sqlite(
    state: State<'_, AppState>,
    req: ConnectSqliteRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_sqlite_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_postgres(
    state: State<'_, AppState>,
    req: ConnectPostgresRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_postgres_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_mysql(
    state: State<'_, AppState>,
    req: ConnectMysqlRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_mysql_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_spanner_sidecar(
    state: State<'_, AppState>,
    req: ConnectSpannerSidecarRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_spanner_sidecar_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn disconnect_source(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<(), IpcError> {
    disconnect_source_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn introspect_schema(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<RelationalSchema, IpcError> {
    introspect_schema_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn introspect_sqlite(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<RelationalSchema, IpcError> {
    introspect_sqlite_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_cached_schema(
    state: State<'_, AppState>,
    profile_id: Uuid,
) -> Result<Option<RelationalSchema>, IpcError> {
    run_store_blocking(state.store.clone(), move |store| {
        store.schema_cache().get_fresh(profile_id)
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn invalidate_schema_cache(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<(), IpcError> {
    invalidate_schema_cache_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_table_ddl(
    state: State<'_, AppState>,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
) -> Result<TableDdlResponse, IpcError> {
    get_table_ddl_impl(&state, connection_id, namespace, table)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn ping_connection(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<HealthStatus, IpcError> {
    ping_connection_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn set_connection_read_only(
    state: State<'_, AppState>,
    connection_id: Uuid,
    read_only: bool,
) -> Result<SetReadOnlyResponse, IpcError> {
    set_connection_read_only_impl(&state, connection_id, read_only)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn save_profile(
    state: State<'_, AppState>,
    req: SaveProfileRequest,
) -> Result<(), IpcError> {
    save_profile_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn list_profiles(state: State<'_, AppState>) -> Result<Vec<ConnectionConfig>, IpcError> {
    run_store_blocking(state.store.clone(), |store| store.profiles().list())
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn delete_profile(
    state: State<'_, AppState>,
    profile_id: Uuid,
) -> Result<bool, IpcError> {
    delete_profile_impl(&state, profile_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_app_settings(state: State<'_, AppState>) -> Result<AppSettings, IpcError> {
    run_store_blocking(state.store.clone(), |store| store.settings().get())
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn update_app_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<(), IpcError> {
    run_store_blocking(state.store.clone(), move |store| {
        store.settings().set(&settings)
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn get_effective_security_policy(
    state: State<'_, AppState>,
) -> Result<EffectiveSecurityPolicy, IpcError> {
    resolve_effective_security_policy_async(&state)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateCheckStatus, IpcError> {
    let updater_pubkey = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let current_version = app.package_info().version.to_string();

    let effective = resolve_effective_security_policy_async(&state)
        .await
        .map_err(IpcError::from)?;

    if let Err(blocked) =
        evaluate_update_check_preflight(&effective, updater_pubkey.as_deref(), &current_version)
    {
        return Ok(blocked);
    }

    if !state.is_updater_registered() {
        return Ok(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version,
            latest_version: None,
            reason: "Restart cairn to initialize the signed updater after exiting Air-Gapped mode"
                .to_string(),
            air_gapped: effective.air_gapped,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        });
    }

    let updater = app
        .updater()
        .map_err(|e| IpcError::from(CairnError::internal(format!("updater init failed: {e}"))))?;

    match updater.check().await {
        Ok(Some(update)) => Ok(UpdateCheckStatus {
            allowed: true,
            update_available: true,
            current_version,
            latest_version: Some(update.version),
            reason: "Signed update available".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        }),
        Ok(None) => Ok(UpdateCheckStatus {
            allowed: true,
            update_available: false,
            current_version,
            latest_version: None,
            reason: "cairn is up to date".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        }),
        Err(err) => Err(IpcError::from(CairnError::network(format!(
            "signed update check failed: {err}"
        )))),
    }
}

#[tauri::command]
pub fn format_sql_command(
    sql: String,
    dialect: Option<String>,
) -> Result<FormatSqlResponse, IpcError> {
    Ok(format_sql_command_impl(&sql, dialect.as_deref()))
}

#[tauri::command]
pub async fn explain_sql(
    state: State<'_, AppState>,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<ExecuteSqlResponse, IpcError> {
    explain_sql_impl(
        &state,
        connection_id,
        sql,
        analyze,
        confirmed_dangerous,
        request_id,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn execute_sql(
    state: State<'_, AppState>,
    req: ExecuteSqlRequest,
) -> Result<ExecuteSqlResponse, IpcError> {
    execute_sql_impl(&state, req).await.map_err(Into::into)
}

/// Binary IPC command returning raw Apache Arrow IPC stream bytes directly via `tauri::ipc::Response`.
#[tauri::command]
pub async fn fetch_arrow_page(
    state: State<'_, AppState>,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> Result<tauri::ipc::Response, IpcError> {
    let bytes = fetch_arrow_page_impl(&state, session_id, offset, limit)
        .await
        .map_err(IpcError::from)?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn export_result_session(
    state: State<'_, AppState>,
    result_id: Uuid,
    format: ExportFormat,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
) -> Result<ExportSessionResponse, IpcError> {
    export_result_session_impl(
        &state,
        result_id,
        format,
        table_name,
        dialect,
        csv_formula_guard,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn cancel_query(state: State<'_, AppState>, request_id: Uuid) -> Result<(), IpcError> {
    cancel_query_impl(&state, request_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn close_result_session(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<(), IpcError> {
    close_result_session_impl(&state, session_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_query_history(
    state: State<'_, AppState>,
    profile_id: Option<Uuid>,
    search: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<HistoryEntry>, IpcError> {
    list_query_history_impl(&state, profile_id, search, limit)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn clear_query_history(
    state: State<'_, AppState>,
    profile_id: Option<Uuid>,
) -> Result<(), IpcError> {
    clear_query_history_impl(&state, profile_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_known_hosts(state: State<'_, AppState>) -> Result<Vec<KnownHostEntry>, IpcError> {
    list_known_hosts_impl(&state).await.map_err(Into::into)
}

#[tauri::command]
pub async fn trust_known_host(
    state: State<'_, AppState>,
    host: String,
    port: Option<u16>,
    key_type: Option<String>,
    fingerprint: String,
) -> Result<KnownHostEntry, IpcError> {
    trust_known_host_impl(&state, host, port, key_type, fingerprint)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn remove_known_host(
    state: State<'_, AppState>,
    host: String,
    port: Option<u16>,
) -> Result<bool, IpcError> {
    remove_known_host_impl(&state, host, port)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_mongodb(
    state: State<'_, AppState>,
    req: ConnectMongodbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_mongodb_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn list_document_databases(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<Vec<String>, IpcError> {
    list_document_databases_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_collections(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<Vec<CollectionMeta>, IpcError> {
    list_collections_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn execute_document_find(
    state: State<'_, AppState>,
    req: ExecuteDocumentFindRequest,
) -> Result<DocumentResultMeta, IpcError> {
    execute_document_find_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn execute_document_aggregate(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
    collection: String,
    pipeline_json: String,
    max_time_ms: Option<u64>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<DocumentResultMeta, IpcError> {
    execute_document_aggregate_impl(
        &state,
        ExecuteDocumentAggregateRequest {
            connection_id,
            database,
            collection,
            pipeline_json,
            max_time_ms,
            confirmed_dangerous,
            request_id,
        },
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn insert_document(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
    collection: String,
    document_json: String,
    confirmed_dangerous: Option<bool>,
) -> Result<InsertDocumentResponse, IpcError> {
    insert_document_impl(
        &state,
        connection_id,
        database,
        collection,
        document_json,
        confirmed_dangerous,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn replace_document(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
    collection: String,
    filter_json: String,
    replacement_json: String,
    confirmed_dangerous: Option<bool>,
) -> Result<ModifyDocumentResponse, IpcError> {
    replace_document_impl(
        &state,
        connection_id,
        database,
        collection,
        filter_json,
        replacement_json,
        confirmed_dangerous,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn delete_document(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
    collection: String,
    filter_json: String,
    confirmed_dangerous: Option<bool>,
) -> Result<DeleteDocumentResponse, IpcError> {
    delete_document_impl(
        &state,
        connection_id,
        database,
        collection,
        filter_json,
        confirmed_dangerous,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn fetch_ndjson_page(
    state: State<'_, AppState>,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> Result<tauri::ipc::Response, IpcError> {
    let bytes = fetch_ndjson_page_impl(&state, session_id, offset, limit)
        .await
        .map_err(IpcError::from)?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn export_ndjson_session(
    state: State<'_, AppState>,
    result_id: Uuid,
    format: ExportFormat,
) -> Result<ExportSessionResponse, IpcError> {
    export_ndjson_session_impl(&state, result_id, format)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn close_ndjson_session(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<(), IpcError> {
    close_ndjson_session_impl(&state, session_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_redis(
    state: State<'_, AppState>,
    req: ConnectRedisRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_redis_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn scan_kv_keys(
    state: State<'_, AppState>,
    connection_id: Uuid,
    cursor: u64,
    pattern: Option<String>,
    count: u32,
    delimiter: Option<String>,
) -> Result<KvScanResponse, IpcError> {
    scan_kv_keys_impl(&state, connection_id, cursor, pattern, count, delimiter)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_kv_value(
    state: State<'_, AppState>,
    connection_id: Uuid,
    key: String,
) -> Result<KvValueEntry, IpcError> {
    get_kv_value_impl(&state, connection_id, key)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn set_kv_value(
    state: State<'_, AppState>,
    connection_id: Uuid,
    key: String,
    value_type: KvValueType,
    value_json: String,
    ttl_seconds: Option<i64>,
    confirmed_dangerous: Option<bool>,
) -> Result<(), IpcError> {
    set_kv_value_impl(
        &state,
        connection_id,
        key,
        value_type,
        value_json,
        ttl_seconds,
        confirmed_dangerous,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn update_kv_ttl(
    state: State<'_, AppState>,
    connection_id: Uuid,
    key: String,
    ttl_seconds: Option<i64>,
    confirmed_dangerous: Option<bool>,
) -> Result<UpdateKvTtlResponse, IpcError> {
    update_kv_ttl_impl(&state, connection_id, key, ttl_seconds, confirmed_dangerous)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn delete_kv_keys(
    state: State<'_, AppState>,
    connection_id: Uuid,
    keys: Vec<String>,
    confirmed_dangerous: Option<bool>,
) -> Result<DeleteKvKeysResponse, IpcError> {
    delete_kv_keys_impl(&state, connection_id, keys, confirmed_dangerous)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn execute_kv_command(
    state: State<'_, AppState>,
    req: ExecuteKvCommandRequest,
) -> Result<KvCommandOutcome, IpcError> {
    execute_kv_command_impl(&state, req)
        .await
        .map_err(Into::into)
}
