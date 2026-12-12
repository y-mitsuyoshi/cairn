//! Tauri v2 IPC command handlers and testable service implementations.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow_array::{RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{
    all_credential_kinds, bind_query_params, extract_query_params, format_sql,
    format_typed_sql_literal, lex_sql, parse_import_json_documents, parse_import_rows,
    preview_import_text, quote_sql_identifier, split_statements, ArrowPageWriter, AuditOutcome,
    CairnError, CairnResult, CollectionMeta, ColumnStats, ColumnSummary, ConnectionConfig,
    CredentialKind, DataSourceDriver, DocumentOpKind, DocumentQuerySpec, EngineId, EnvironmentTag,
    ExecutionContext, ExecutionIntent, ExplainPlanResult, ExportFormat, ExportOptions,
    HealthStatus, ImportFormat, ImportPreview, KvCommandOutcome, KvScanPage, KvTopology,
    KvValueEntry, KvValueType, ParamBindValue, PolicyDecision, QueryParamSpec, QueryResultMeta,
    RedactedAuditEvent, Redactor, RelationalExecutionOutcome, RelationalSchema, SecretString,
    ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, SqlStatement, SqlToken, SqlTokenKind,
    MAX_IMPORT_BYTES,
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
    AppSettings, HistoryEntry, HostKeyCheckResult, KnownHostEntry, SavedQuery, Store,
    DEFAULT_SCHEMA_CACHE_TTL_SECS, MAX_HISTORY_ENTRIES,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_updater::UpdaterExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::demo::{
    connect_demo_sqlite_impl, get_sqlite_path_hints_impl, normalize_sqlite_path, user_home_dir,
    ConnectDemoSqliteRequest, ConnectDemoSqliteResponse, SqlitePathHintsResponse,
};
use crate::state::{ActiveConnection, AppState};
use crate::updater::{evaluate_update_check_preflight, EffectiveSecurityPolicy, UpdateCheckStatus};

/// Upper bound on inline string exports returned over IPC to prevent host/WebView OOM.
pub const MAX_INLINE_EXPORT_BYTES: usize = 50 * 1024 * 1024;
const DEFAULT_HISTORY_LIMIT: usize = 200;
const DEFAULT_SAVED_QUERIES_LIMIT: usize = 200;
const MAX_SAVED_QUERIES_LIMIT: usize = 1_000;
const DEFAULT_IMPORT_BATCH_SIZE: usize = 500;
const MAX_SQL_IMPORT_BATCH_SIZE: usize = 2_000;
const MAX_DOC_IMPORT_BATCH_SIZE: usize = 1_000;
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
    #[serde(default)]
    pub params: Option<HashMap<String, ParamBindValue>>,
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
pub struct ExportToFileResponse {
    pub path: String,
    pub rows_exported: u64,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportExecutionResponse {
    pub rows_imported: u64,
    pub batches_executed: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchDatabaseResponse {
    pub database: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillProcessResponse {
    pub killed: bool,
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
    #[serde(default)]
    pub tls_enabled: bool,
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
            .field("tls_enabled", &self.tls_enabled)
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
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub read_timestamp_rfc3339: Option<String>,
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
            .field("access_token", &redacted_opt(&self.access_token))
            .field("read_timestamp_rfc3339", &self.read_timestamp_rfc3339)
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
    /// Optional list of `CredentialKind` slots to explicitly remove from `CredentialProvider`.
    #[serde(default)]
    pub clear_secrets: Option<Vec<CredentialKind>>,
}

impl fmt::Debug for SaveProfileRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret_count = self.secrets.as_ref().map_or(0, HashMap::len);
        f.debug_struct("SaveProfileRequest")
            .field("profile", &self.profile)
            .field("password", &redacted_opt(&self.password))
            .field("secrets_count", &secret_count)
            .field("clear_secrets", &self.clear_secrets)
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

pub(crate) async fn register_connection_pub(
    state: &AppState,
    profile_id: Uuid,
    environment: EnvironmentTag,
    read_only: bool,
    driver: Arc<dyn DataSourceDriver>,
) -> CairnResult<ConnectResponse> {
    register_connection(state, profile_id, environment, read_only, driver).await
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
    let health = match driver.ping(&ctx).await {
        Ok(h) => h,
        Err(err) => {
            let _ = driver.disconnect().await;
            return Err(err);
        }
    };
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

async fn evaluate_and_audit_relational_policy(
    state: &AppState,
    ctx: &ExecutionContext,
    engine: EngineId,
    policy_sql: &str,
    statements: &[SqlStatement],
    audit_cmd: &str,
) -> CairnResult<()> {
    let decision = state
        .policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: ctx.clone(),
            engine,
            sql: policy_sql.to_string(),
            statements: statements.to_vec(),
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

    let normalized = req.file_path.as_deref().map(normalize_sqlite_path);
    let driver = match normalized.as_deref() {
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

/// Returns `true` ONLY when `host` explicitly points to an in-process mock (`mock://...`)
/// or a parsed loopback host (`localhost`, `127.0.0.0/8`, `[::1]`, `::1`).
///
/// Rejects remote hosts, userinfo tricks (`http://localhost@evil.com`), control characters,
/// and subdomain spoofing (`127.0.0.1.evil.com`) so Air-Gapped mode can never be bypassed.
pub fn is_local_spanner_emulator(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }

    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("mock://") {
        return true;
    }

    let without_scheme = if let Some(sep) = trimmed.find("://") {
        let scheme = &trimmed[..sep];
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return false;
        }
        &trimmed[sep + 3..]
    } else {
        trimmed
    };

    let authority_end = without_scheme
        .find(['/', '?', '#'])
        .unwrap_or(without_scheme.len());
    let authority = &without_scheme[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let Some(close_idx) = rest.find(']') else {
            return false;
        };
        let ip_str = &rest[..close_idx];
        let after = &rest[close_idx + 1..];
        if !after.is_empty() {
            let Some(port_str) = after.strip_prefix(':') else {
                return false;
            };
            if port_str.parse::<u16>().is_err() {
                return false;
            }
        }
        return ip_str
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    }

    let colon_count = authority.bytes().filter(|&b| b == b':').count();
    let host_part = if colon_count == 0 {
        authority
    } else if colon_count == 1 {
        let Some((h, port_str)) = authority.split_once(':') else {
            return false;
        };
        if port_str.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        return authority
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    };

    if host_part.eq_ignore_ascii_case("localhost") {
        return true;
    }

    host_part
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

pub async fn connect_spanner_sidecar_impl(
    state: &AppState,
    req: ConnectSpannerSidecarRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let (read_only, effective_policy) =
        resolve_effective_read_only(state, environment, req.read_only.unwrap_or(false)).await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_local_emulator = req
        .emulator_host
        .as_deref()
        .is_some_and(is_local_spanner_emulator);
    if effective_policy.air_gapped && !is_local_emulator {
        return Err(CairnError::policy_denied(
            "Air-Gapped mode blocks launching external-network sidecar plugin `cairn-plugin-spanner` (only loopback or mock:// emulators are allowed)",
        ));
    }
    let binary_path = resolve_spanner_sidecar_binary(req.binary_path.as_deref())?;

    let resolved_access_token = resolve_password(
        state,
        profile_id,
        req.access_token,
        CredentialKind::CloudCredential,
    )
    .await?;

    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path,
        expected_sha256: req.expected_sha256,
        engine: EngineId::CloudSpanner,
        requires_external_network: !is_local_emulator,
    };

    let core_dialect = match req.dialect.as_deref() {
        Some("postgres") => SqlDialect::Postgres,
        _ => SqlDialect::SpannerGoogleSql,
    };

    let mut connect_params = serde_json::json!({
        "projectId": req.project_id,
        "instanceId": req.instance_id,
        "databaseId": req.database_id,
        "dialect": req.dialect.unwrap_or_else(|| "google_sql".to_string()),
        "readOnly": read_only,
        "staleReadSecs": req.stale_read_secs,
        "emulatorHost": req.emulator_host,
        "readTimestampRfc3339": req.read_timestamp_rfc3339,
    });
    if let Some(token) = resolved_access_token.as_ref() {
        if let Some(obj) = connect_params.as_object_mut() {
            obj.insert(
                "accessToken".to_string(),
                serde_json::Value::String(token.expose().to_string()),
            );
        }
    }

    let driver = SidecarDriver::spawn_and_connect(
        manifest,
        effective_policy.air_gapped,
        connect_params,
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

    if let Some(to_clear) = req.clear_secrets {
        for kind in to_clear {
            let _ = state.credentials.delete_secret(profile_id, kind).await;
        }
    }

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

/// Strip leading `EXPLAIN` / `EXPLAIN QUERY PLAN` / `EXPLAIN ANALYZE` / `EXPLAIN (...)` /
/// `EXPLAIN FORMAT=...` clauses so running EXPLAIN on an already-EXPLAINed statement never
/// produces `EXPLAIN EXPLAIN ...`.
pub fn strip_leading_explain_clause(sql: &str, dialect: SqlDialect) -> String {
    let mut current = sql.trim().to_string();
    for _ in 0..4 {
        let tokens = lex_sql(&current, dialect);
        let non_trivia: Vec<&SqlToken> = tokens
            .iter()
            .filter(|t| {
                !matches!(
                    t.kind,
                    SqlTokenKind::Whitespace
                        | SqlTokenKind::LineComment
                        | SqlTokenKind::BlockComment
                )
            })
            .collect();
        let Some(first) = non_trivia.first() else {
            break;
        };
        if first.kind != SqlTokenKind::Word {
            break;
        }
        let first_kw = current
            .get(first.start..first.end)
            .unwrap_or("")
            .to_ascii_uppercase();
        if first_kw != "EXPLAIN" {
            break;
        }

        let mut idx = 1usize;
        while idx < non_trivia.len() {
            let tok = non_trivia[idx];
            if tok.kind == SqlTokenKind::LParen {
                let mut depth = 1usize;
                idx += 1;
                while idx < non_trivia.len() && depth > 0 {
                    match non_trivia[idx].kind {
                        SqlTokenKind::LParen => depth += 1,
                        SqlTokenKind::RParen => depth -= 1,
                        _ => {}
                    }
                    idx += 1;
                }
                continue;
            }
            if tok.kind == SqlTokenKind::Word {
                let word = current
                    .get(tok.start..tok.end)
                    .unwrap_or("")
                    .to_ascii_uppercase();
                match word.as_str() {
                    "ANALYZE" | "ANALYSE" | "VERBOSE" | "EXTENDED" | "PARTITIONS" => {
                        idx += 1;
                        continue;
                    }
                    "QUERY" => {
                        if let Some(next_tok) = non_trivia.get(idx + 1) {
                            if next_tok.kind == SqlTokenKind::Word
                                && current
                                    .get(next_tok.start..next_tok.end)
                                    .unwrap_or("")
                                    .eq_ignore_ascii_case("PLAN")
                            {
                                idx += 2;
                                continue;
                            }
                        }
                        break;
                    }
                    "FORMAT" => {
                        if let Some(eq_tok) = non_trivia.get(idx + 1) {
                            if current.get(eq_tok.start..eq_tok.end) == Some("=")
                                && non_trivia.get(idx + 2).is_some()
                            {
                                idx += 3;
                                continue;
                            }
                        }
                        break;
                    }
                    _ => break,
                }
            }
            break;
        }

        let Some(target_tok) = non_trivia.get(idx) else {
            break;
        };
        let next = current
            .get(target_tok.start..)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if next.is_empty() || next == current {
            break;
        }
        current = next;
    }
    current
}

/// Strictly validate and sanitize a user-supplied export filename into a single safe basename.
///
/// Rejects path separators (`/`, `\`), parent traversal (`..`), drive prefixes (`:`), NUL/control
/// characters, dot-prefixed/trailing-dot names, and Windows reserved device names so WebView IPC
/// can NEVER escape the dedicated `cairn-exports` directory.
pub fn sanitize_export_filename(raw: &str) -> CairnResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "export file name must not be empty",
        ));
    }
    if trimmed.len() > 200 {
        return Err(CairnError::invalid_input(
            "export file name must be at most 200 bytes",
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains("..")
        || trimmed.contains(['<', '>', '"', '|', '?', '*'])
        || trimmed.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(CairnError::invalid_input(
            "export file name must be a plain basename without path separators, traversal segments, or NTFS-illegal characters",
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.starts_with('.') || trimmed.ends_with('.') {
        return Err(CairnError::invalid_input(
            "export file name must not start or end with '.'",
        ));
    }

    let stem_upper = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    if matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(CairnError::invalid_input(
            "export file name uses a reserved OS device name",
        ));
    }

    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(trimmed.to_string()),
        _ => Err(CairnError::invalid_input(
            "export file name must be a single safe file name",
        )),
    }
}

/// Resolve the default user export directory (`<home>/Downloads/cairn-exports` or `<home>/cairn-exports`),
/// preferring `USERPROFILE` on Windows so Git Bash/MSYS2 `HOME` never redirects native exports.
pub fn default_export_dir() -> PathBuf {
    if let Some(home_dir) = user_home_dir() {
        let downloads = home_dir.join("Downloads");
        if downloads.is_dir() {
            return downloads.join("cairn-exports");
        }
        return home_dir.join("cairn-exports");
    }
    std::env::temp_dir().join("cairn-exports")
}

fn create_private_temp_file(path: &Path) -> io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn finalize_atomic_export(tmp_path: &Path, dest_path: &Path) -> CairnResult<()> {
    #[cfg(windows)]
    {
        if dest_path.exists() {
            let _ = std::fs::remove_file(dest_path);
        }
    }
    std::fs::rename(tmp_path, dest_path).map_err(|e| {
        let _ = std::fs::remove_file(tmp_path);
        let msg = format!("failed to finalize export file: {e}");
        CairnError::io(io::Error::new(e.kind(), msg))
    })
}

pub fn extract_sql_params_impl(sql: &str, dialect: Option<&str>) -> Vec<QueryParamSpec> {
    extract_query_params(sql, resolve_sql_dialect(dialect))
}

fn parse_import_format(raw: Option<&str>) -> CairnResult<Option<ImportFormat>> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "csv" | "tsv" => Ok(Some(ImportFormat::Csv)),
        "json" => Ok(Some(ImportFormat::Json)),
        "ndjson" | "jsonl" => Ok(Some(ImportFormat::Ndjson)),
        other => Err(CairnError::invalid_input(format!(
            "unsupported import format `{other}` (expected csv, tsv, json, or ndjson)"
        ))),
    }
}

/// Split a schema-qualified table pick (e.g. `analytics.events`) into `(namespace, table)` when
/// an explicit `namespace` was not separately provided.
pub fn split_qualified_table_name(
    namespace: Option<&str>,
    table: &str,
) -> (Option<String>, String) {
    let tbl = table.trim();
    if let Some(ns) = namespace.map(str::trim).filter(|s| !s.is_empty()) {
        return (Some(ns.to_string()), tbl.to_string());
    }
    if let Some((left, right)) = tbl.split_once('.') {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && !r.is_empty() && !r.contains('.') {
            return (Some(l.to_string()), r.to_string());
        }
    }
    (None, tbl.to_string())
}

fn lookup_schema_column_types(
    schema: &RelationalSchema,
    namespace: Option<&str>,
    table: &str,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let table_lower = table.to_ascii_lowercase();
    let ns_lower = namespace.map(str::to_ascii_lowercase);

    let matched_table = if let Some(target_ns) = ns_lower.as_deref() {
        schema
            .namespaces
            .iter()
            .find(|ns| ns.name.to_ascii_lowercase() == target_ns)
            .and_then(|ns| {
                ns.tables
                    .iter()
                    .find(|t| t.name.to_ascii_lowercase() == table_lower)
            })
    } else {
        schema
            .namespaces
            .iter()
            .find(|ns| {
                let n = ns.name.to_ascii_lowercase();
                n == "main" || n == "public"
            })
            .and_then(|ns| {
                ns.tables
                    .iter()
                    .find(|t| t.name.to_ascii_lowercase() == table_lower)
            })
            .or_else(|| {
                schema.namespaces.iter().find_map(|ns| {
                    ns.tables
                        .iter()
                        .find(|t| t.name.to_ascii_lowercase() == table_lower)
                })
            })
    };

    if let Some(tbl) = matched_table {
        for col in &tbl.columns {
            map.insert(col.name.to_ascii_lowercase(), col.data_type.clone());
        }
    }
    map
}

fn infer_fallback_type_from_rows(
    rows: &[Vec<Option<String>>],
    src_idx: usize,
) -> Option<&'static str> {
    let mut saw_any = false;
    let mut all_int = true;
    let mut all_float = true;
    let mut all_bool = true;

    for row in rows.iter().take(64) {
        let Some(raw) = row
            .get(src_idx)
            .and_then(|c| c.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        saw_any = true;
        if raw.parse::<i64>().is_err() {
            all_int = false;
        }
        if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
            all_float = false;
        }
        if !raw.eq_ignore_ascii_case("true") && !raw.eq_ignore_ascii_case("false") {
            all_bool = false;
        }
    }

    if !saw_any {
        None
    } else if all_int {
        Some("integer")
    } else if all_float {
        Some("float")
    } else if all_bool {
        Some("boolean")
    } else {
        None
    }
}

pub async fn explain_sql_structured_impl(
    state: &AppState,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
    params: Option<HashMap<String, ParamBindValue>>,
) -> CairnResult<ExplainPlanResult> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
    let dialect = rel.dialect();

    let effective_sql = if let Some(param_map) = params.as_ref() {
        bind_query_params(&sql, dialect, param_map)?
    } else {
        sql
    };

    let statements = split_statements(&effective_sql, dialect);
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

    let target_sql = strip_leading_explain_clause(&statements[0].raw_slice, dialect);
    let target_stmts = split_statements(&target_sql, dialect);
    if target_stmts.is_empty() {
        return Err(CairnError::invalid_input(
            "EXPLAIN input contains no executable SQL statement",
        ));
    }
    if target_stmts.len() > 1 {
        return Err(CairnError::invalid_input(
            "EXPLAIN supports a single SQL statement at a time",
        ));
    }

    // SQLite only runs read-only `EXPLAIN QUERY PLAN` and never executes the query.
    let use_analyze = analyze.unwrap_or(false) && engine != EngineId::Sqlite;
    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = req_id;

    let policy_sql = if use_analyze {
        format!("EXPLAIN ANALYZE {target_sql}")
    } else {
        format!("EXPLAIN {target_sql}")
    };
    let policy_stmts = split_statements(&policy_sql, dialect);
    evaluate_and_audit_relational_policy(
        state,
        &ctx,
        engine,
        &policy_sql,
        &policy_stmts,
        &policy_sql,
    )
    .await?;

    if use_analyze && environment.is_production() && !ctx.confirmed_dangerous {
        let _ = state
            .audit
            .record(RedactedAuditEvent::new(
                &ctx,
                engine,
                &policy_sql,
                AuditOutcome::ConfirmationRequired,
                0,
                None,
                Some("CONFIRMATION_REQUIRED".to_string()),
            ))
            .await;
        return Err(CairnError::confirmation_required(
            "EXPLAIN ANALYZE executes the query on Production environment and requires explicit confirmation",
        ));
    }

    state
        .register_cancel(req_id, connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let res = rel.explain_structured(&ctx, &target_sql, use_analyze).await;
    state.remove_cancel(req_id).await;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match res {
        Ok(plan) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &policy_sql,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(plan.root_nodes.len() as u64),
                    None,
                ))
                .await;
            Ok(plan)
        }
        Err(err) => {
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
                    &policy_sql,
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

pub async fn explain_sql_impl(
    state: &AppState,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExecuteSqlResponse> {
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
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

    let target_sql = strip_leading_explain_clause(&statements[0].raw_slice, dialect);
    let use_analyze = analyze.unwrap_or(false);

    if engine == EngineId::CloudSpanner {
        let req_id = request_id.unwrap_or_else(Uuid::new_v4);
        let started = Instant::now();
        let plan = explain_sql_structured_impl(
            state,
            connection_id,
            target_sql.clone(),
            Some(use_analyze),
            confirmed_dangerous,
            Some(req_id),
            None,
        )
        .await?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let lines: Vec<String> = if plan.raw_plan.is_empty() {
            Vec::new()
        } else {
            plan.raw_plan.lines().map(str::to_string).collect()
        };
        let spill_dir = state.spill_dir.clone();
        let handle = tokio::task::spawn_blocking(move || {
            let schema = Arc::new(Schema::new(vec![Field::new(
                "QUERY PLAN",
                DataType::Utf8,
                false,
            )]));
            let mut writer = ArrowPageWriter::create(&spill_dir, Arc::clone(&schema))?;
            if !lines.is_empty() {
                let col = Arc::new(StringArray::from(lines));
                let batch = RecordBatch::try_new(schema, vec![col]).map_err(|e| {
                    CairnError::internal(format!("failed to build spanner explain batch: {e}"))
                })?;
                writer.write_batch(&batch)?;
            }
            writer.finish()
        })
        .await
        .map_err(|e| CairnError::internal(format!("spanner explain spill task failed: {e}")))??;

        let total_rows = handle.total_rows;
        let session_id = state.register_arrow_session(connection_id, handle).await;
        let columns = vec![ColumnSummary {
            name: "QUERY PLAN".to_string(),
            data_type: "Utf8".to_string(),
            nullable: false,
        }];
        let sql_preview = build_sql_preview(&target_sql);
        let meta = QueryResultMeta {
            session_id: Some(session_id),
            columns: columns.clone(),
            total_rows,
            rows_affected: None,
            elapsed_ms,
            is_result_set: true,
        };
        let stmt_meta = StatementResultMeta {
            statement_index: 0,
            sql_preview,
            result_id: Some(session_id),
            columns,
            total_rows,
            rows_affected: None,
            elapsed_ms,
            is_result_set: true,
        };
        return Ok(ExecuteSqlResponse {
            request_id: req_id,
            result: meta,
            results: vec![stmt_meta],
        });
    }

    if use_analyze
        && engine != EngineId::Sqlite
        && environment.is_production()
        && !confirmed_dangerous.unwrap_or(false)
    {
        let ctx = ExecutionContext::new(profile_id, environment, read_only)
            .with_confirmed_dangerous(false);
        let audit_cmd = format!("EXPLAIN ANALYZE {target_sql}");
        let _ = state
            .audit
            .record(RedactedAuditEvent::new(
                &ctx,
                engine,
                &audit_cmd,
                AuditOutcome::ConfirmationRequired,
                0,
                None,
                Some("CONFIRMATION_REQUIRED".to_string()),
            ))
            .await;
        return Err(CairnError::confirmation_required(
            "EXPLAIN ANALYZE executes the query on Production environment and requires explicit confirmation",
        ));
    }

    let explain_sql = match (engine, dialect) {
        (_, SqlDialect::Sqlite) => format!("EXPLAIN QUERY PLAN {target_sql}"),
        (_, SqlDialect::Postgres) => {
            if use_analyze {
                format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT TEXT) {target_sql}")
            } else {
                format!("EXPLAIN (FORMAT TEXT) {target_sql}")
            }
        }
        (EngineId::MariaDb, _) => {
            if use_analyze {
                format!("ANALYZE {target_sql}")
            } else {
                format!("EXPLAIN {target_sql}")
            }
        }
        (_, SqlDialect::Mysql) => {
            if use_analyze {
                format!("EXPLAIN ANALYZE {target_sql}")
            } else {
                format!("EXPLAIN {target_sql}")
            }
        }
        (_, SqlDialect::SpannerGoogleSql | SqlDialect::Ansi) => format!("EXPLAIN {target_sql}"),
    };

    execute_sql_impl(
        state,
        ExecuteSqlRequest {
            connection_id,
            sql: explain_sql,
            confirmed_dangerous,
            request_id,
            params: None,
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

    let effective_sql = if let Some(param_map) = req.params.as_ref() {
        bind_query_params(&req.sql, dialect, param_map)?
    } else {
        req.sql.clone()
    };

    let statements = split_statements(&effective_sql, dialect);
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

    evaluate_and_audit_relational_policy(
        state,
        &ctx,
        engine,
        &effective_sql,
        &statements,
        &effective_sql,
    )
    .await?;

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
                    &effective_sql,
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
                    &effective_sql,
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

pub async fn compute_column_stats_impl(
    state: &AppState,
    result_id: Uuid,
    column_index: usize,
    top_k: Option<usize>,
) -> CairnResult<ColumnStats> {
    let handle = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("result session not found"))?
    };

    let k = top_k.unwrap_or(10).clamp(1, 100);
    let cancel = CancellationToken::new();

    tokio::task::spawn_blocking(move || handle.compute_column_stats(column_index, k, &cancel))
        .await
        .map_err(|e| CairnError::internal(format!("column stats task failed: {e}")))?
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

fn stream_to_atomic_file<F>(
    target_dir: &Path,
    safe_name: &str,
    write_fn: F,
) -> CairnResult<ExportToFileResponse>
where
    F: FnOnce(&mut io::BufWriter<std::fs::File>) -> CairnResult<cairn_core::ExportSummary>,
{
    let dir_display = target_dir.display();
    std::fs::create_dir_all(target_dir).map_err(|e| {
        let msg = format!("failed to create export directory `{dir_display}`: {e}");
        CairnError::io(io::Error::new(e.kind(), msg))
    })?;

    let dest_path = target_dir.join(safe_name);
    let tmp_path = target_dir.join(format!(".{safe_name}.{}.tmp", Uuid::new_v4().simple()));
    let tmp_display = tmp_path.display();
    let file = create_private_temp_file(&tmp_path).map_err(|e| {
        let msg = format!("failed to create temporary export file `{tmp_display}`: {e}");
        CairnError::io(io::Error::new(e.kind(), msg))
    })?;
    let mut writer = io::BufWriter::with_capacity(64 * 1024, file);

    let summary = match write_fn(&mut writer) {
        Ok(s) => s,
        Err(err) => {
            drop(writer);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    let inner_file = match writer.into_inner() {
        Ok(f) => f,
        Err(err) => {
            let io_err = err.into_error();
            let _ = std::fs::remove_file(&tmp_path);
            let msg = format!("failed to flush buffered export file: {io_err}");
            return Err(CairnError::io(io::Error::new(io_err.kind(), msg)));
        }
    };
    if let Err(err) = inner_file.sync_data() {
        drop(inner_file);
        let _ = std::fs::remove_file(&tmp_path);
        let msg = format!("failed to sync export file to disk: {err}");
        return Err(CairnError::io(io::Error::new(err.kind(), msg)));
    }
    drop(inner_file);

    finalize_atomic_export(&tmp_path, &dest_path)?;

    Ok(ExportToFileResponse {
        path: dest_path.to_string_lossy().into_owned(),
        rows_exported: summary.rows_exported,
        bytes_written: summary.bytes_written,
    })
}

async fn resolve_session_audit_meta(
    state: &AppState,
    session_id: Uuid,
) -> (Option<Uuid>, Uuid, EnvironmentTag, bool, EngineId) {
    let owner_conn = {
        let owners = state.session_owners.read().await;
        owners.get(&session_id).copied()
    };
    if let Some(conn_id) = owner_conn {
        if let Ok((driver, profile_id, env, ro)) = lookup_connection(state, conn_id).await {
            return (Some(conn_id), profile_id, env, ro, driver.engine_id());
        }
    }
    (
        owner_conn,
        Uuid::nil(),
        EnvironmentTag::Development,
        true,
        EngineId::Sqlite,
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn export_result_to_path_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    target_dir: &Path,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExportToFileResponse> {
    let safe_name = sanitize_export_filename(&file_name)?;
    let handle = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("result session not found"))?
    };

    let (owner_conn, profile_id, env, ro, engine) =
        resolve_session_audit_meta(state, result_id).await;
    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel = CancellationToken::new();
    let mut ctx =
        ExecutionContext::new(profile_id, env, ro).with_cancellation_token(cancel.clone());
    ctx.request_id = req_id;
    state
        .register_cancel(req_id, owner_conn.unwrap_or_else(Uuid::nil), cancel.clone())
        .await;

    let opts = ExportOptions {
        table_name,
        dialect: dialect.as_deref().map(|d| resolve_sql_dialect(Some(d))),
        csv_formula_guard: csv_formula_guard.unwrap_or(false),
    };
    let dir_owned = target_dir.to_path_buf();
    let name_for_task = safe_name.clone();
    let started = Instant::now();

    let res = tokio::task::spawn_blocking(move || {
        stream_to_atomic_file(&dir_owned, &name_for_task, |writer| {
            handle.export_to_writer(format, &opts, writer, &cancel)
        })
    })
    .await
    .map_err(|e| CairnError::internal(format!("arrow disk export task failed: {e}")))?;

    state.remove_cancel(req_id).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let audit_cmd = format!("EXPORT_RESULT_TO_FILE {format:?} {safe_name}");

    match res {
        Ok(resp) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(resp.rows_exported),
                    None,
                ))
                .await;
            Ok(resp)
        }
        Err(err) => {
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

#[allow(clippy::too_many_arguments)]
pub async fn export_result_to_file_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExportToFileResponse> {
    let target_dir = default_export_dir();
    export_result_to_path_impl(
        state,
        result_id,
        format,
        &target_dir,
        file_name,
        table_name,
        dialect,
        csv_formula_guard,
        request_id,
    )
    .await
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

#[allow(clippy::too_many_arguments)]
pub async fn export_ndjson_to_path_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    target_dir: &Path,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExportToFileResponse> {
    let safe_name = sanitize_export_filename(&file_name)?;
    let handle = {
        let sessions = state.ndjson_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("document result session not found"))?
    };

    let (owner_conn, profile_id, env, ro, engine) =
        resolve_session_audit_meta(state, result_id).await;
    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel = CancellationToken::new();
    let mut ctx =
        ExecutionContext::new(profile_id, env, ro).with_cancellation_token(cancel.clone());
    ctx.request_id = req_id;
    state
        .register_cancel(req_id, owner_conn.unwrap_or_else(Uuid::nil), cancel.clone())
        .await;

    let opts = ExportOptions {
        table_name,
        dialect: dialect.as_deref().map(|d| resolve_sql_dialect(Some(d))),
        csv_formula_guard: csv_formula_guard.unwrap_or(false),
    };
    let dir_owned = target_dir.to_path_buf();
    let name_for_task = safe_name.clone();
    let started = Instant::now();

    let res = tokio::task::spawn_blocking(move || {
        stream_to_atomic_file(&dir_owned, &name_for_task, |writer| {
            handle.export_to_writer(format, &opts, writer, &cancel)
        })
    })
    .await
    .map_err(|e| CairnError::internal(format!("ndjson disk export task failed: {e}")))?;

    state.remove_cancel(req_id).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let audit_cmd = format!("EXPORT_NDJSON_TO_FILE {format:?} {safe_name}");

    match res {
        Ok(resp) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(resp.rows_exported),
                    None,
                ))
                .await;
            Ok(resp)
        }
        Err(err) => {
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

#[allow(clippy::too_many_arguments)]
pub async fn export_ndjson_to_file_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ExportToFileResponse> {
    let target_dir = default_export_dir();
    export_ndjson_to_path_impl(
        state,
        result_id,
        format,
        &target_dir,
        file_name,
        table_name,
        dialect,
        csv_formula_guard,
        request_id,
    )
    .await
}

pub async fn export_ndjson_session_impl(
    state: &AppState,
    result_id: Uuid,
    format: ExportFormat,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
) -> CairnResult<ExportSessionResponse> {
    let handle = {
        let sessions = state.ndjson_sessions.read().await;
        sessions
            .get(&result_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("document result session not found"))?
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

pub async fn list_saved_queries_impl(
    state: &AppState,
    folder: Option<String>,
    tag: Option<String>,
    profile_id: Option<Uuid>,
    search: Option<String>,
    limit: Option<usize>,
) -> CairnResult<Vec<SavedQuery>> {
    let clamped_limit = limit
        .unwrap_or(DEFAULT_SAVED_QUERIES_LIMIT)
        .clamp(1, MAX_SAVED_QUERIES_LIMIT);
    run_store_blocking(state.store.clone(), move |store| {
        store.saved_queries().list_filtered(
            folder.as_deref(),
            tag.as_deref(),
            profile_id,
            search.as_deref(),
            clamped_limit,
        )
    })
    .await
}

pub async fn save_query_snippet_impl(
    state: &AppState,
    snippet: SavedQuery,
) -> CairnResult<SavedQuery> {
    run_store_blocking(state.store.clone(), move |store| {
        store.saved_queries().upsert(&snippet)
    })
    .await
}

pub async fn delete_query_snippet_impl(state: &AppState, id: Uuid) -> CairnResult<bool> {
    run_store_blocking(state.store.clone(), move |store| {
        store.saved_queries().delete(id)
    })
    .await
}

pub async fn list_saved_query_folders_impl(state: &AppState) -> CairnResult<Vec<String>> {
    run_store_blocking(state.store.clone(), |store| {
        store.saved_queries().list_folders()
    })
    .await
}

pub async fn preview_import_content_impl(
    content: String,
    format: Option<String>,
    sample_rows: Option<usize>,
) -> CairnResult<ImportPreview> {
    if content.len() > MAX_IMPORT_BYTES {
        return Err(CairnError::invalid_input(format!(
            "import payload exceeds maximum allowed size of {} MiB ({} bytes)",
            MAX_IMPORT_BYTES / (1024 * 1024),
            content.len()
        )));
    }
    let parsed_format = parse_import_format(format.as_deref())?;
    let limit = sample_rows.unwrap_or(20).clamp(1, 200);
    tokio::task::spawn_blocking(move || preview_import_text(&content, parsed_format, limit))
        .await
        .map_err(|e| CairnError::internal(format!("import preview task failed: {e}")))?
}

#[allow(clippy::too_many_arguments)]
pub async fn import_data_to_table_impl(
    state: &AppState,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
    content: String,
    format: Option<String>,
    column_mapping: HashMap<String, String>,
    batch_size: Option<usize>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ImportExecutionResponse> {
    let (resolved_ns, resolved_table) = split_qualified_table_name(namespace.as_deref(), &table);
    if resolved_table.is_empty() {
        return Err(CairnError::invalid_input(
            "import target table name must not be empty",
        ));
    }
    if content.trim().is_empty() {
        return Err(CairnError::invalid_input(
            "import content must not be empty",
        ));
    }
    if content.len() > MAX_IMPORT_BYTES {
        return Err(CairnError::invalid_input(format!(
            "import payload exceeds maximum allowed size of {} MiB ({} bytes)",
            MAX_IMPORT_BYTES / (1024 * 1024),
            content.len()
        )));
    }

    let parsed_format = parse_import_format(format.as_deref())?;
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
    let dialect = rel.dialect();

    let batch = tokio::task::spawn_blocking(move || parse_import_rows(&content, parsed_format))
        .await
        .map_err(|e| CairnError::internal(format!("import parse task failed: {e}")))??;

    let mut mapped_cols: Vec<(usize, String)> = Vec::new();
    let mut seen_targets: HashSet<String> = HashSet::new();
    for (src_idx, src_name) in batch.columns.iter().enumerate() {
        if let Some(target_raw) = column_mapping.get(src_name) {
            let target = target_raw.trim();
            if target.is_empty() {
                continue;
            }
            let target_lower = target.to_ascii_lowercase();
            if !seen_targets.insert(target_lower) {
                return Err(CairnError::invalid_input(format!(
                    "duplicate target column `{target}` in columnMapping"
                )));
            }
            mapped_cols.push((src_idx, target.to_string()));
        }
    }
    if mapped_cols.is_empty() {
        return Err(CairnError::invalid_input(
            "columnMapping must map at least one source column to a target table column",
        ));
    }

    let qualified_table = match resolved_ns.as_deref() {
        Some(ns) => format!(
            "{}.{}",
            quote_sql_identifier(ns, dialect),
            quote_sql_identifier(&resolved_table, dialect)
        ),
        None => quote_sql_identifier(&resolved_table, dialect),
    };
    let col_list = mapped_cols
        .iter()
        .map(|(_, dst)| quote_sql_identifier(dst, dialect))
        .collect::<Vec<_>>()
        .join(", ");

    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = req_id;

    let policy_sql = format!("INSERT INTO {qualified_table} ({col_list}) VALUES (NULL)");
    let policy_stmts = split_statements(&policy_sql, dialect);
    let audit_cmd = format!(
        "IMPORT_DATA_TO_TABLE {qualified_table} (rows={})",
        batch.rows.len()
    );
    evaluate_and_audit_relational_policy(
        state,
        &ctx,
        engine,
        &policy_sql,
        &policy_stmts,
        &audit_cmd,
    )
    .await?;

    if batch.rows.is_empty() {
        let _ = state
            .audit
            .record(RedactedAuditEvent::new(
                &ctx,
                engine,
                &audit_cmd,
                AuditOutcome::Succeeded,
                0,
                Some(0),
                None,
            ))
            .await;
        return Ok(ImportExecutionResponse {
            rows_imported: 0,
            batches_executed: 0,
            elapsed_ms: 0,
        });
    }

    let schema_col_types = rel
        .introspect_schema(&ctx)
        .await
        .ok()
        .map(|sch| lookup_schema_column_types(&sch, resolved_ns.as_deref(), &resolved_table))
        .unwrap_or_default();
    let col_type_hints: Vec<Option<String>> = mapped_cols
        .iter()
        .map(|(src_idx, dst)| {
            schema_col_types
                .get(&dst.to_ascii_lowercase())
                .cloned()
                .or_else(|| {
                    infer_fallback_type_from_rows(&batch.rows, *src_idx).map(str::to_string)
                })
        })
        .collect();

    let effective_batch_size = batch_size
        .unwrap_or(DEFAULT_IMPORT_BATCH_SIZE)
        .clamp(1, MAX_SQL_IMPORT_BATCH_SIZE);
    let use_explicit_tx = !matches!(engine, EngineId::CloudSpanner);

    state
        .register_cancel(req_id, connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let mut tx_started = false;
    let mut rows_imported: u64 = 0;
    let mut batches_executed: u64 = 0;

    let import_res: CairnResult<()> = async {
        if use_explicit_tx {
            rel.execute_query(&ctx, "BEGIN").await?;
            tx_started = true;
        }
        for chunk in batch.rows.chunks(effective_batch_size) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let mut values_sql = String::with_capacity(chunk.len() * 64);
            for (row_idx, row) in chunk.iter().enumerate() {
                if row_idx > 0 {
                    values_sql.push_str(", ");
                }
                values_sql.push('(');
                for (col_pos, (src_idx, _)) in mapped_cols.iter().enumerate() {
                    if col_pos > 0 {
                        values_sql.push_str(", ");
                    }
                    let cell = row.get(*src_idx).and_then(|v| v.as_deref());
                    let hint = col_type_hints.get(col_pos).and_then(|h| h.as_deref());
                    values_sql.push_str(&format_typed_sql_literal(cell, hint, dialect));
                }
                values_sql.push(')');
            }
            let insert_sql =
                format!("INSERT INTO {qualified_table} ({col_list}) VALUES {values_sql}");
            rel.execute_query(&ctx, &insert_sql).await?;
            rows_imported = rows_imported.saturating_add(chunk.len() as u64);
            batches_executed = batches_executed.saturating_add(1);
        }
        if use_explicit_tx {
            rel.execute_query(&ctx, "COMMIT").await?;
            tx_started = false;
        }
        Ok(())
    }
    .await;

    if import_res.is_err() && tx_started {
        let rollback_ctx = ExecutionContext::new(profile_id, environment, read_only)
            .with_confirmed_dangerous(true);
        let _ = rel.execute_query(&rollback_ctx, "ROLLBACK").await;
    }

    state.remove_cancel(req_id).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    match import_res {
        Ok(()) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(rows_imported),
                    None,
                ))
                .await;
            Ok(ImportExecutionResponse {
                rows_imported,
                batches_executed,
                elapsed_ms,
            })
        }
        Err(err) => {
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

#[allow(clippy::too_many_arguments)]
pub async fn import_documents_impl(
    state: &AppState,
    connection_id: Uuid,
    database: String,
    collection: String,
    content: String,
    format: Option<String>,
    batch_size: Option<usize>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> CairnResult<ImportExecutionResponse> {
    let db_trimmed = database.trim().to_string();
    let coll_trimmed = collection.trim().to_string();
    if db_trimmed.is_empty() || coll_trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "import target database and collection must not be empty",
        ));
    }
    if content.trim().is_empty() {
        return Err(CairnError::invalid_input(
            "import content must not be empty",
        ));
    }
    if content.len() > MAX_IMPORT_BYTES {
        return Err(CairnError::invalid_input(format!(
            "import payload exceeds maximum allowed size of {} MiB ({} bytes)",
            MAX_IMPORT_BYTES / (1024 * 1024),
            content.len()
        )));
    }

    let parsed_format = parse_import_format(format.as_deref())?;
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let engine = driver.engine_id();

    let docs =
        tokio::task::spawn_blocking(move || parse_import_json_documents(&content, parsed_format))
            .await
            .map_err(|e| {
                CairnError::internal(format!("document import parse task failed: {e}"))
            })??;

    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = req_id;

    let audit_cmd = format!(
        "IMPORT_DOCUMENTS {db_trimmed}.{coll_trimmed} (docs={})",
        docs.len()
    );
    evaluate_and_audit_document_policy(
        state,
        &ctx,
        engine,
        &db_trimmed,
        &coll_trimmed,
        DocumentOpKind::Insert,
        false,
        &audit_cmd,
    )
    .await?;

    if docs.is_empty() {
        let _ = state
            .audit
            .record(RedactedAuditEvent::new(
                &ctx,
                engine,
                &audit_cmd,
                AuditOutcome::Succeeded,
                0,
                Some(0),
                None,
            ))
            .await;
        return Ok(ImportExecutionResponse {
            rows_imported: 0,
            batches_executed: 0,
            elapsed_ms: 0,
        });
    }

    let effective_batch_size = batch_size
        .unwrap_or(DEFAULT_IMPORT_BATCH_SIZE)
        .clamp(1, MAX_DOC_IMPORT_BATCH_SIZE);

    state
        .register_cancel(req_id, connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let mut rows_imported: u64 = 0;
    let mut batches_executed: u64 = 0;

    let import_res: CairnResult<()> = async {
        for chunk in docs.chunks(effective_batch_size) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let inserted = doc_driver
                .insert_documents_batch(&ctx, &db_trimmed, &coll_trimmed, chunk)
                .await?;
            rows_imported = rows_imported.saturating_add(inserted);
            batches_executed = batches_executed.saturating_add(1);
        }
        Ok(())
    }
    .await;

    state.remove_cancel(req_id).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    match import_res {
        Ok(()) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(rows_imported),
                    None,
                ))
                .await;
            Ok(ImportExecutionResponse {
                rows_imported,
                batches_executed,
                elapsed_ms,
            })
        }
        Err(err) => {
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

pub async fn list_databases_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<Vec<String>> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    if let Some(rel) = driver.relational() {
        rel.list_databases(&ctx).await
    } else if let Some(doc) = driver.document() {
        doc.list_databases(&ctx).await
    } else if let Some(kv) = driver.key_value() {
        match kv.topology_info(&ctx).await? {
            KvTopology::Cluster => Ok(vec!["0".to_string()]),
            KvTopology::Standalone | KvTopology::Sentinel => {
                Ok((0u8..16).map(|n| n.to_string()).collect())
            }
        }
    } else {
        Err(CairnError::unsupported(
            "database listing is not supported by this driver",
        ))
    }
}

pub async fn switch_database_impl(
    state: &AppState,
    connection_id: Uuid,
    database: String,
) -> CairnResult<SwitchDatabaseResponse> {
    let db_trimmed = database.trim();
    if db_trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "target database name must not be empty",
        ));
    }

    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);

    if let Some(rel) = driver.relational() {
        rel.switch_database(db_trimmed).await?;
        let _ = run_store_blocking(state.store.clone(), move |store| {
            store.schema_cache().invalidate(profile_id)
        })
        .await;
        Ok(SwitchDatabaseResponse {
            database: db_trimmed.to_string(),
        })
    } else if let Some(doc) = driver.document() {
        doc.switch_database(db_trimmed).await?;
        let _ = run_store_blocking(state.store.clone(), move |store| {
            store.schema_cache().invalidate(profile_id)
        })
        .await;
        Ok(SwitchDatabaseResponse {
            database: db_trimmed.to_string(),
        })
    } else if let Some(kv) = driver.key_value() {
        let idx_str = db_trimmed
            .strip_prefix("db")
            .or_else(|| db_trimmed.strip_prefix("DB"))
            .unwrap_or(db_trimmed);
        let db_index = idx_str.parse::<u8>().map_err(|_| {
            CairnError::invalid_input(format!(
                "invalid Redis/Valkey database index `{db_trimmed}` (expected integer 0..15)"
            ))
        })?;
        kv.select_database(&ctx, db_index).await?;
        Ok(SwitchDatabaseResponse {
            database: db_index.to_string(),
        })
    } else {
        Err(CairnError::unsupported(
            "database switching is not supported by this driver",
        ))
    }
}

pub async fn list_server_processes_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<Vec<ServerProcessEntry>> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    if let Some(rel) = driver.relational() {
        rel.list_processes(&ctx).await
    } else if let Some(doc) = driver.document() {
        doc.list_processes(&ctx).await
    } else if let Some(kv) = driver.key_value() {
        kv.list_clients(&ctx).await
    } else {
        Err(CairnError::unsupported(
            "server process listing is not supported by this driver",
        ))
    }
}

pub async fn kill_server_process_impl(
    state: &AppState,
    connection_id: Uuid,
    process_id: String,
    confirmed_dangerous: Option<bool>,
) -> CairnResult<KillProcessResponse> {
    let pid = process_id.trim();
    if pid.is_empty() {
        return Err(CairnError::invalid_input("process ID must not be empty"));
    }

    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let engine = driver.engine_id();
    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(confirmed_dangerous.unwrap_or(false));
    let audit_cmd = format!("KILL_SERVER_PROCESS {pid}");
    let started = Instant::now();

    let kill_res: CairnResult<bool> = if let Some(rel) = driver.relational() {
        let policy_sql = format!("KILL QUERY {pid}");
        let policy_stmts = split_statements(&policy_sql, rel.dialect());
        evaluate_and_audit_relational_policy(
            state,
            &ctx,
            engine,
            &policy_sql,
            &policy_stmts,
            &audit_cmd,
        )
        .await?;
        rel.kill_process(&ctx, pid).await
    } else if let Some(doc) = driver.document() {
        evaluate_and_audit_document_policy(
            state,
            &ctx,
            engine,
            "admin",
            "$cmd",
            DocumentOpKind::DeleteOne,
            false,
            &audit_cmd,
        )
        .await?;
        doc.kill_process(&ctx, pid).await
    } else if let Some(kv) = driver.key_value() {
        let cmd = vec![
            "CLIENT".to_string(),
            "KILL".to_string(),
            "ID".to_string(),
            pid.to_string(),
        ];
        evaluate_and_audit_kv_policy(state, &ctx, engine, &cmd, &audit_cmd).await?;
        let outcome = kv.execute_command(&ctx, &cmd).await?;
        Ok(outcome.reply_text.trim() != "0")
    } else {
        Err(CairnError::unsupported(
            "server process termination is not supported by this driver",
        ))
    };

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match kill_res {
        Ok(killed) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(u64::from(killed)),
                    None,
                ))
                .await;
            Ok(KillProcessResponse { killed })
        }
        Err(err) => {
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

pub async fn get_server_metrics_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<ServerMetricsSnapshot> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    if let Some(rel) = driver.relational() {
        rel.server_metrics(&ctx).await
    } else if let Some(doc) = driver.document() {
        doc.server_metrics(&ctx).await
    } else if let Some(kv) = driver.key_value() {
        kv.server_metrics(&ctx).await
    } else {
        Err(CairnError::unsupported(
            "server metrics collection is not supported by this driver",
        ))
    }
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
        tls_enabled: req.tls_enabled,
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
    database: Option<String>,
) -> CairnResult<Vec<CollectionMeta>> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let db_opt = database.as_deref().map(str::trim).filter(|s| !s.is_empty());
    doc_driver.list_collections_in_database(&ctx, db_opt).await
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
    cursor_token: Option<String>,
) -> CairnResult<KvScanResponse> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let delim = delimiter.as_deref().unwrap_or(":");
    let effective_token = cursor_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| (cursor != 0).then(|| cursor.to_string()));
    let page = kv
        .scan_keys_with_token(
            &ctx,
            effective_token.as_deref(),
            pattern.as_deref(),
            count,
            delim,
        )
        .await?;
    let key_names: Vec<String> = page.keys.iter().map(|k| k.key.clone()).collect();
    let tree = build_prefix_tree(&key_names, delim);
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
pub async fn connect_demo_sqlite(
    state: State<'_, AppState>,
    req: Option<ConnectDemoSqliteRequest>,
) -> Result<ConnectDemoSqliteResponse, IpcError> {
    connect_demo_sqlite_impl(&state, req.unwrap_or_default())
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub fn get_sqlite_path_hints(state: State<'_, AppState>) -> SqlitePathHintsResponse {
    get_sqlite_path_hints_impl(&state)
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
pub fn extract_sql_params(sql: String, dialect: Option<String>) -> Vec<QueryParamSpec> {
    extract_sql_params_impl(&sql, dialect.as_deref())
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
pub async fn explain_sql_structured(
    state: State<'_, AppState>,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
    params: Option<HashMap<String, ParamBindValue>>,
) -> Result<ExplainPlanResult, IpcError> {
    explain_sql_structured_impl(
        &state,
        connection_id,
        sql,
        analyze,
        confirmed_dangerous,
        request_id,
        params,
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

#[tauri::command]
pub async fn compute_column_stats(
    state: State<'_, AppState>,
    result_id: Uuid,
    column_index: usize,
    top_k: Option<usize>,
) -> Result<ColumnStats, IpcError> {
    compute_column_stats_impl(&state, result_id, column_index, top_k)
        .await
        .map_err(Into::into)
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
#[allow(clippy::too_many_arguments)]
pub async fn export_result_to_file(
    state: State<'_, AppState>,
    result_id: Uuid,
    format: ExportFormat,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<ExportToFileResponse, IpcError> {
    export_result_to_file_impl(
        &state,
        result_id,
        format,
        file_name,
        table_name,
        dialect,
        csv_formula_guard,
        request_id,
    )
    .await
    .map_err(Into::into)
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
pub async fn list_saved_queries(
    state: State<'_, AppState>,
    folder: Option<String>,
    tag: Option<String>,
    profile_id: Option<Uuid>,
    search: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<SavedQuery>, IpcError> {
    list_saved_queries_impl(&state, folder, tag, profile_id, search, limit)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn save_query_snippet(
    state: State<'_, AppState>,
    snippet: SavedQuery,
) -> Result<SavedQuery, IpcError> {
    save_query_snippet_impl(&state, snippet)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn delete_query_snippet(state: State<'_, AppState>, id: Uuid) -> Result<bool, IpcError> {
    delete_query_snippet_impl(&state, id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_saved_query_folders(state: State<'_, AppState>) -> Result<Vec<String>, IpcError> {
    list_saved_query_folders_impl(&state)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn preview_import_content(
    content: String,
    format: Option<String>,
    sample_rows: Option<usize>,
) -> Result<ImportPreview, IpcError> {
    preview_import_content_impl(content, format, sample_rows)
        .await
        .map_err(Into::into)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn import_data_to_table(
    state: State<'_, AppState>,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
    content: String,
    format: Option<String>,
    column_mapping: HashMap<String, String>,
    batch_size: Option<usize>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<ImportExecutionResponse, IpcError> {
    import_data_to_table_impl(
        &state,
        connection_id,
        namespace,
        table,
        content,
        format,
        column_mapping,
        batch_size,
        confirmed_dangerous,
        request_id,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn import_documents(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
    collection: String,
    content: String,
    format: Option<String>,
    batch_size: Option<usize>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<ImportExecutionResponse, IpcError> {
    import_documents_impl(
        &state,
        connection_id,
        database,
        collection,
        content,
        format,
        batch_size,
        confirmed_dangerous,
        request_id,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn list_databases(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<Vec<String>, IpcError> {
    list_databases_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn switch_database(
    state: State<'_, AppState>,
    connection_id: Uuid,
    database: String,
) -> Result<SwitchDatabaseResponse, IpcError> {
    switch_database_impl(&state, connection_id, database)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_server_processes(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<Vec<ServerProcessEntry>, IpcError> {
    list_server_processes_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn kill_server_process(
    state: State<'_, AppState>,
    connection_id: Uuid,
    process_id: String,
    confirmed_dangerous: Option<bool>,
) -> Result<KillProcessResponse, IpcError> {
    kill_server_process_impl(&state, connection_id, process_id, confirmed_dangerous)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_server_metrics(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<ServerMetricsSnapshot, IpcError> {
    get_server_metrics_impl(&state, connection_id)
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
    database: Option<String>,
) -> Result<Vec<CollectionMeta>, IpcError> {
    list_collections_impl(&state, connection_id, database)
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
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
) -> Result<ExportSessionResponse, IpcError> {
    export_ndjson_session_impl(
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
#[allow(clippy::too_many_arguments)]
pub async fn export_ndjson_to_file(
    state: State<'_, AppState>,
    result_id: Uuid,
    format: ExportFormat,
    file_name: String,
    table_name: Option<String>,
    dialect: Option<String>,
    csv_formula_guard: Option<bool>,
    request_id: Option<Uuid>,
) -> Result<ExportToFileResponse, IpcError> {
    export_ndjson_to_file_impl(
        &state,
        result_id,
        format,
        file_name,
        table_name,
        dialect,
        csv_formula_guard,
        request_id,
    )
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
    cursor: Option<u64>,
    pattern: Option<String>,
    count: Option<u32>,
    delimiter: Option<String>,
    cursor_token: Option<String>,
) -> Result<KvScanResponse, IpcError> {
    scan_kv_keys_impl(
        &state,
        connection_id,
        cursor.unwrap_or(0),
        pattern,
        count.unwrap_or(200),
        delimiter,
        cursor_token,
    )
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
