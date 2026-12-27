//! Tauri v2 IPC command handlers and testable service implementations.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow_array::{RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{
    all_credential_kinds, bind_query_params, default_spill_dir, diff_schemas, ensure_spill_dir,
    exchange_gcp_oauth_token, extract_query_params, format_sql, format_sql_literal,
    format_typed_sql_literal, lex_sql, load_gcp_adc, parse_gcp_adc_json,
    parse_import_json_documents, parse_import_rows, preview_import_text, quote_sql_identifier,
    split_statements, statement_at_cursor, ArrowPageWriter, AuditOutcome, CairnError, CairnResult,
    CloudAuthConfig, CloudAuthMode, CloudProvider, CollectionMeta, ColumnStats, ColumnSummary,
    ConnectionConfig, CredentialKind, DataSourceDriver, DdlAction, DocumentOpKind,
    DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext, ExecutionIntent,
    ExplainPlanResult, ExportFormat, ExportOptions, HealthStatus, ImportFormat, ImportPreview,
    KvCommandOutcome, KvScanPage, KvTopology, KvValueEntry, KvValueType, ParamBindValue,
    PolicyDecision, ProgressiveArrowHandle, ProgressiveExecutionOutcome, ProgressiveSessionStatus,
    QueryParamSpec, QueryResultMeta, RedactedAuditEvent, Redactor, RelationalExecutionOutcome,
    RelationalSchema, SchemaDiffOptions, SchemaDiffReport, SchemaDiffResult, SchemaSnapshot,
    SecretString, ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, SqlStatement, SqlToken,
    SqlTokenKind, TableInfoSummary, TableMeta, GCP_CLOUD_PLATFORM_SCOPE, MAX_IMPORT_BYTES,
};
use cairn_drivers_nosql::{
    build_prefix_tree, CosmosDbAuth, CosmosDbConnectOptions, CosmosDbDriver, CouchDbAuth,
    CouchDbConnectOptions, CouchDbDriver, DynamoDbConnectOptions, DynamoDbDriver,
    ElasticsearchAuth, ElasticsearchConnectOptions, ElasticsearchDriver, FirestoreAuth,
    FirestoreConnectOptions, FirestoreDriver, MemcachedConnectOptions, MemcachedDriver,
    MongoConnectOptions, MongoDriver, PrefixTreeNode, RedisConnectOptions, RedisDriver,
    RedisTopologyConfig, DEFAULT_FIRESTORE_DATABASE, GCP_DATASTORE_SCOPE,
};
use cairn_drivers_sql::{
    resolve_aws_credentials, AthenaConnectOptions, AthenaDriver, BigQueryConnectOptions,
    BigQueryDriver, CassandraConnectOptions, CassandraDriver, ClickHouseConnectOptions,
    ClickHouseDriver, CloudIamRuntimeOptions, DuckDbConnectOptions, DuckDbDriver, HostKeyVerifier,
    LibsqlConnectOptions, LibsqlDriver, MssqlConnectOptions, MssqlDriver, MysqlConnectOptions,
    MysqlDriver, OracleAuth, OracleConnectOptions, OracleDriver, PostgresConnectOptions,
    PostgresDriver, SnowflakeAuth, SnowflakeConnectOptions, SnowflakeDriver, SqliteDriver, SshAuth,
    SshTunnelConfig, SshTunnelHandle, TlsConfig,
};
use cairn_plugin_host::{PluginManifest, SidecarDriver};
use cairn_store::{
    normalize_update_channel, AiSettings, AppSettings, HistoryEntry, HostKeyCheckResult,
    ImportProfilesResult, KnownHostEntry, McpSettings, SavedQuery, Store,
    DEFAULT_SCHEMA_CACHE_TTL_SECS, MAX_HISTORY_ENTRIES,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State, Url};
use tauri_plugin_updater::UpdaterExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::cloud_commands::{redact_cairn_error, InlineOverlayCredentialProvider};
use crate::demo::{
    connect_demo_sqlite_impl, get_sqlite_path_hints_impl, normalize_sqlite_path, user_home_dir,
    ConnectDemoSqliteRequest, ConnectDemoSqliteResponse, SqlitePathHintsResponse,
};
use crate::state::{ActiveConnection, AppState};
use crate::updater::{
    evaluate_install_update_preflight, evaluate_update_check_preflight,
    fetch_downloads_manifest_https, is_symlink_or_reparse_point,
    load_effective_enterprise_policy_fail_closed, parse_downloads_manifest_to_status,
    resolve_manifest_feed_url, resolve_signed_updater_endpoints, should_initialize_updater,
    EffectiveSecurityPolicy, UpdateCheckMode, UpdateCheckStatus, UpdateInstallResult,
    UpdateProgressEvent, DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL,
};

/// Optional build-time SHA-256 digest of the bundled `cairn-plugin-spanner` sidecar binary.
const BUNDLED_SPANNER_SHA256: Option<&str> = option_env!("CAIRN_BUNDLED_SPANNER_SHA256");

/// Upper bound on inline string exports returned over IPC to prevent host/WebView OOM.
pub const MAX_INLINE_EXPORT_BYTES: usize = 50 * 1024 * 1024;
/// Upper bound on row/document count per IPC page fetch to prevent host/WebView OOM (P1 #8).
pub const MAX_PAGE_LIMIT: usize = 10_000;
/// Upper bound on serialized IPC page bytes returned by `fetch_arrow_page`/`fetch_ndjson_page` (P1 #8).
pub const MAX_PAGE_SLICE_BYTES: usize = 32 * 1024 * 1024;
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
pub(crate) async fn run_store_blocking<T, F>(store: Store, f: F) -> CairnResult<T>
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

pub(crate) fn redacted_opt(val: &Option<String>) -> &'static str {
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
    #[serde(default)]
    pub engine: Option<EngineId>,
    pub host: String,
    pub port: Option<u16>,
    pub database: String,
    pub username: String,
    pub password: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    pub ssh: Option<SshConnectInput>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
    #[serde(default)]
    pub azure_client_secret: Option<String>,
    #[serde(default)]
    pub azure_session_token_id: Option<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectPostgresRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectPostgresRequest")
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
            .field("cloud_auth", &self.cloud_auth)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
            )
            .field(
                "azure_client_secret",
                &redacted_opt(&self.azure_client_secret),
            )
            .field("azure_session_token_id", &self.azure_session_token_id)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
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
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
    #[serde(default)]
    pub azure_client_secret: Option<String>,
    #[serde(default)]
    pub azure_session_token_id: Option<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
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
            .field("cloud_auth", &self.cloud_auth)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
            )
            .field(
                "azure_client_secret",
                &redacted_opt(&self.azure_client_secret),
            )
            .field("azure_session_token_id", &self.azure_session_token_id)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectClickhouseRequest {
    pub profile_id: Option<Uuid>,
    pub host: String,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    pub ssh: Option<SshConnectInput>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectClickhouseRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectClickhouseRequest")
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
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectBigqueryRequest {
    pub profile_id: Option<Uuid>,
    pub project_id: String,
    pub dataset: Option<String>,
    pub location: Option<String>,
    pub access_token: Option<String>,
    pub endpoint_url: Option<String>,
    pub maximum_bytes_billed: Option<u64>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectBigqueryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectBigqueryRequest")
            .field("profile_id", &self.profile_id)
            .field("project_id", &self.project_id)
            .field("dataset", &self.dataset)
            .field("location", &self.location)
            .field("access_token", &redacted_opt(&self.access_token))
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("maximum_bytes_billed", &self.maximum_bytes_billed)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("cloud_auth", &self.cloud_auth)
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
            )
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectLibsqlRequest {
    pub profile_id: Option<Uuid>,
    pub url: String,
    pub auth_token: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectLibsqlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectLibsqlRequest")
            .field("profile_id", &self.profile_id)
            .field("url", &Redactor::redact(&self.url))
            .field("auth_token", &redacted_opt(&self.auth_token))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectCassandraRequest {
    pub profile_id: Option<Uuid>,
    pub host: String,
    pub port: Option<u16>,
    pub keyspace: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub consistency: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    pub ssh: Option<SshConnectInput>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectCassandraRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectCassandraRequest")
            .field("profile_id", &self.profile_id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("keyspace", &self.keyspace)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("consistency", &self.consistency)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("ssh", &self.ssh)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSqlServerRequest {
    pub profile_id: Option<Uuid>,
    pub host: String,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: String,
    pub password: Option<String>,
    pub access_token: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub tls_strict_tds8: Option<bool>,
    pub ssh: Option<SshConnectInput>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
    #[serde(default)]
    pub azure_client_secret: Option<String>,
    #[serde(default)]
    pub azure_session_token_id: Option<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectSqlServerRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectSqlServerRequest")
            .field("profile_id", &self.profile_id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("access_token", &redacted_opt(&self.access_token))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("tls_strict_tds8", &self.tls_strict_tds8)
            .field("ssh", &self.ssh)
            .field("cloud_auth", &self.cloud_auth)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
            )
            .field(
                "azure_client_secret",
                &redacted_opt(&self.azure_client_secret),
            )
            .field("azure_session_token_id", &self.azure_session_token_id)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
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
    #[serde(default)]
    pub is_streaming: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_error: Option<String>,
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
pub struct ExportSqlDumpResponse {
    pub path: String,
    pub tables_exported: u64,
    pub rows_exported: u64,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementAtCursorResponse {
    pub sql: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub statement_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildDdlSqlResponse {
    pub sql: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProfilesJsonResponse {
    pub json: String,
    pub count: usize,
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
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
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
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRedisRequest {
    pub profile_id: Option<Uuid>,
    #[serde(default)]
    pub engine: Option<EngineId>,
    pub topology: RedisTopologyConfig,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectRedisRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectRedisRequest")
            .field("profile_id", &self.profile_id)
            .field("engine", &self.engine)
            .field("topology", &self.topology)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectElasticsearchRequest {
    pub profile_id: Option<Uuid>,
    pub endpoint_url: String,
    #[serde(default)]
    pub auth_mode: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
    pub bearer_token: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectElasticsearchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectElasticsearchRequest")
            .field("profile_id", &self.profile_id)
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("auth_mode", &self.auth_mode)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("api_key", &redacted_opt(&self.api_key))
            .field("bearer_token", &redacted_opt(&self.bearer_token))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDynamodbRequest {
    pub profile_id: Option<Uuid>,
    pub region: String,
    #[serde(default)]
    pub access_key_id: String,
    pub secret_access_key: Option<String>,
    pub session_token: Option<String>,
    pub endpoint_url: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectDynamodbRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let access_key_redacted = if self.access_key_id.is_empty() {
            "None"
        } else {
            "[REDACTED]"
        };
        f.debug_struct("ConnectDynamodbRequest")
            .field("profile_id", &self.profile_id)
            .field("region", &self.region)
            .field("access_key_id", &access_key_redacted)
            .field("secret_access_key", &redacted_opt(&self.secret_access_key))
            .field("session_token", &redacted_opt(&self.session_token))
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("cloud_auth", &self.cloud_auth)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectCouchdbRequest {
    pub profile_id: Option<Uuid>,
    pub endpoint_url: String,
    pub default_database: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub bearer_token: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectCouchdbRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectCouchdbRequest")
            .field("profile_id", &self.profile_id)
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("default_database", &self.default_database)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("bearer_token", &redacted_opt(&self.bearer_token))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectMemcachedRequest {
    pub profile_id: Option<Uuid>,
    pub host: String,
    pub port: Option<u16>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub io_timeout_ms: Option<u64>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDuckdbRequest {
    pub profile_id: Option<Uuid>,
    pub file_path: Option<String>,
    pub endpoint_url: Option<String>,
    pub auth_token: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectDuckdbRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectDuckdbRequest")
            .field("profile_id", &self.profile_id)
            .field(
                "file_path",
                &self.file_path.as_deref().map(Redactor::redact),
            )
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("auth_token", &redacted_opt(&self.auth_token))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSnowflakeRequest {
    pub profile_id: Option<Uuid>,
    pub account: String,
    pub warehouse: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub role: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub auth_token: Option<String>,
    pub private_key_pem: Option<String>,
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectSnowflakeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectSnowflakeRequest")
            .field("profile_id", &self.profile_id)
            .field("account", &self.account)
            .field("warehouse", &self.warehouse)
            .field("database", &self.database)
            .field("schema", &self.schema)
            .field("role", &self.role)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("auth_token", &redacted_opt(&self.auth_token))
            .field("private_key_pem", &redacted_opt(&self.private_key_pem))
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("cloud_auth", &self.cloud_auth)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectAthenaRequest {
    pub profile_id: Option<Uuid>,
    pub region: String,
    pub workgroup: Option<String>,
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub output_location: Option<String>,
    pub aws_profile: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub session_token: Option<String>,
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectAthenaRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectAthenaRequest")
            .field("profile_id", &self.profile_id)
            .field("region", &self.region)
            .field("workgroup", &self.workgroup)
            .field("catalog", &self.catalog)
            .field("database", &self.database)
            .field("output_location", &self.output_location)
            .field("aws_profile", &self.aws_profile)
            .field("access_key_id", &redacted_opt(&self.access_key_id))
            .field("secret_access_key", &redacted_opt(&self.secret_access_key))
            .field("session_token", &redacted_opt(&self.session_token))
            .field(
                "endpoint_url",
                &self.endpoint_url.as_deref().map(Redactor::redact),
            )
            .field("cloud_auth", &self.cloud_auth)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectOracleRequest {
    pub profile_id: Option<Uuid>,
    pub endpoint_url: String,
    pub schema: Option<String>,
    pub auth_mode: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub bearer_token: Option<String>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectOracleRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOracleRequest")
            .field("profile_id", &self.profile_id)
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("schema", &self.schema)
            .field("auth_mode", &self.auth_mode)
            .field("username", &self.username)
            .field("password", &redacted_opt(&self.password))
            .field("bearer_token", &redacted_opt(&self.bearer_token))
            .field("cloud_auth", &self.cloud_auth)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectCosmosdbRequest {
    pub profile_id: Option<Uuid>,
    pub endpoint_url: String,
    pub database: String,
    pub auth_mode: Option<String>,
    pub master_key: Option<String>,
    pub access_token: Option<String>,
    pub azure_client_secret: Option<String>,
    pub azure_session_token_id: Option<String>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectCosmosdbRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectCosmosdbRequest")
            .field("profile_id", &self.profile_id)
            .field("endpoint_url", &Redactor::redact(&self.endpoint_url))
            .field("database", &self.database)
            .field("auth_mode", &self.auth_mode)
            .field("master_key", &redacted_opt(&self.master_key))
            .field("access_token", &redacted_opt(&self.access_token))
            .field(
                "azure_client_secret",
                &redacted_opt(&self.azure_client_secret),
            )
            .field("azure_session_token_id", &self.azure_session_token_id)
            .field("cloud_auth", &self.cloud_auth)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectFirestoreRequest {
    pub profile_id: Option<Uuid>,
    pub project_id: String,
    pub database_id: Option<String>,
    pub emulator_url: Option<String>,
    pub auth_mode: Option<String>,
    pub access_token: Option<String>,
    pub service_account_json: Option<String>,
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
    pub tls: Option<TlsConfig>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for ConnectFirestoreRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectFirestoreRequest")
            .field("profile_id", &self.profile_id)
            .field("project_id", &self.project_id)
            .field("database_id", &self.database_id)
            .field(
                "emulator_url",
                &self.emulator_url.as_deref().map(Redactor::redact),
            )
            .field("auth_mode", &self.auth_mode)
            .field("access_token", &redacted_opt(&self.access_token))
            .field(
                "service_account_json",
                &redacted_opt(&self.service_account_json),
            )
            .field("cloud_auth", &self.cloud_auth)
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

/// Internally-tagged dry-run connection test payload supporting all 26 engines.
#[derive(Clone, Deserialize)]
#[serde(tag = "engine", rename_all = "snake_case")]
pub enum TestConnectionRequest {
    Sqlite(ConnectSqliteRequest),
    Postgres(ConnectPostgresRequest),
    CockroachDb(ConnectPostgresRequest),
    Redshift(ConnectPostgresRequest),
    Mysql(ConnectMysqlRequest),
    MariaDb(ConnectMysqlRequest),
    TiDb(ConnectMysqlRequest),
    CloudSpanner(ConnectSpannerSidecarRequest),
    ClickHouse(ConnectClickhouseRequest),
    BigQuery(ConnectBigqueryRequest),
    Libsql(ConnectLibsqlRequest),
    Cassandra(ConnectCassandraRequest),
    SqlServer(ConnectSqlServerRequest),
    DuckDb(ConnectDuckdbRequest),
    Snowflake(ConnectSnowflakeRequest),
    Athena(ConnectAthenaRequest),
    Oracle(ConnectOracleRequest),
    MongoDb(ConnectMongodbRequest),
    Elasticsearch(ConnectElasticsearchRequest),
    DynamoDb(ConnectDynamodbRequest),
    CouchDb(ConnectCouchdbRequest),
    CosmosDb(ConnectCosmosdbRequest),
    Firestore(ConnectFirestoreRequest),
    Redis(ConnectRedisRequest),
    Valkey(ConnectRedisRequest),
    Memcached(ConnectMemcachedRequest),
}

impl TestConnectionRequest {
    pub fn engine_id(&self) -> EngineId {
        match self {
            Self::Sqlite(_) => EngineId::Sqlite,
            Self::Postgres(_) => EngineId::Postgres,
            Self::CockroachDb(_) => EngineId::CockroachDb,
            Self::Redshift(_) => EngineId::Redshift,
            Self::Mysql(_) => EngineId::Mysql,
            Self::MariaDb(_) => EngineId::MariaDb,
            Self::TiDb(_) => EngineId::TiDb,
            Self::CloudSpanner(_) => EngineId::CloudSpanner,
            Self::ClickHouse(_) => EngineId::ClickHouse,
            Self::BigQuery(_) => EngineId::BigQuery,
            Self::Libsql(_) => EngineId::Libsql,
            Self::Cassandra(_) => EngineId::Cassandra,
            Self::SqlServer(_) => EngineId::SqlServer,
            Self::DuckDb(_) => EngineId::DuckDb,
            Self::Snowflake(_) => EngineId::Snowflake,
            Self::Athena(_) => EngineId::Athena,
            Self::Oracle(_) => EngineId::Oracle,
            Self::MongoDb(_) => EngineId::MongoDb,
            Self::Elasticsearch(_) => EngineId::Elasticsearch,
            Self::DynamoDb(_) => EngineId::DynamoDb,
            Self::CouchDb(_) => EngineId::CouchDb,
            Self::CosmosDb(_) => EngineId::CosmosDb,
            Self::Firestore(_) => EngineId::Firestore,
            Self::Redis(_) => EngineId::Redis,
            Self::Valkey(_) => EngineId::Valkey,
            Self::Memcached(_) => EngineId::Memcached,
        }
    }
}

impl fmt::Debug for TestConnectionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(r) => f.debug_tuple("Sqlite").field(r).finish(),
            Self::Postgres(r) => f.debug_tuple("Postgres").field(r).finish(),
            Self::CockroachDb(r) => f.debug_tuple("CockroachDb").field(r).finish(),
            Self::Redshift(r) => f.debug_tuple("Redshift").field(r).finish(),
            Self::Mysql(r) => f.debug_tuple("Mysql").field(r).finish(),
            Self::MariaDb(r) => f.debug_tuple("MariaDb").field(r).finish(),
            Self::TiDb(r) => f.debug_tuple("TiDb").field(r).finish(),
            Self::CloudSpanner(r) => f.debug_tuple("CloudSpanner").field(r).finish(),
            Self::ClickHouse(r) => f.debug_tuple("ClickHouse").field(r).finish(),
            Self::BigQuery(r) => f.debug_tuple("BigQuery").field(r).finish(),
            Self::Libsql(r) => f.debug_tuple("Libsql").field(r).finish(),
            Self::Cassandra(r) => f.debug_tuple("Cassandra").field(r).finish(),
            Self::SqlServer(r) => f.debug_tuple("SqlServer").field(r).finish(),
            Self::DuckDb(r) => f.debug_tuple("DuckDb").field(r).finish(),
            Self::Snowflake(r) => f.debug_tuple("Snowflake").field(r).finish(),
            Self::Athena(r) => f.debug_tuple("Athena").field(r).finish(),
            Self::Oracle(r) => f.debug_tuple("Oracle").field(r).finish(),
            Self::MongoDb(r) => f.debug_tuple("MongoDb").field(r).finish(),
            Self::Elasticsearch(r) => f.debug_tuple("Elasticsearch").field(r).finish(),
            Self::DynamoDb(r) => f.debug_tuple("DynamoDb").field(r).finish(),
            Self::CouchDb(r) => f.debug_tuple("CouchDb").field(r).finish(),
            Self::CosmosDb(r) => f.debug_tuple("CosmosDb").field(r).finish(),
            Self::Firestore(r) => f.debug_tuple("Firestore").field(r).finish(),
            Self::Redis(r) => f.debug_tuple("Redis").field(r).finish(),
            Self::Valkey(r) => f.debug_tuple("Valkey").field(r).finish(),
            Self::Memcached(r) => f.debug_tuple("Memcached").field(r).finish(),
        }
    }
}

/// Redacted result returned by dry-run `test_connection` (never mutates active tabs/connections).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestConnectionResponse {
    pub ok: bool,
    pub latency_ms: u64,
    pub server_version: Option<String>,
    pub engine: EngineId,
    pub tls_active: bool,
    pub ssh_active: bool,
    pub message: String,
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
    #[serde(default)]
    pub cloud_auth: Option<CloudAuthConfig>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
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
            .field("cloud_auth", &self.cloud_auth)
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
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
        let do_verify = || {
            self.store.known_hosts().verify_or_pin(
                host_port,
                key_type,
                sha256_fingerprint,
                self.trust_on_first_use,
            )
        };
        let check_res = match tokio::runtime::Handle::try_current() {
            Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(do_verify)?
            }
            _ => do_verify()?,
        };
        match check_res {
            HostKeyCheckResult::Trusted | HostKeyCheckResult::NewlyTrusted => Ok(()),
            HostKeyCheckResult::Mismatch { expected, actual } => Err(CairnError::tls(format!(
                "SSH host key mismatch for `{host_port}` (possible MITM): expected {expected}, got {actual}"
            ))),
        }
    }
}

/// Resolve effective `(environment, read_only, EffectiveSecurityPolicy)` enforcing that a caller
/// referencing a saved `profile_id` can NEVER downgrade `Production` to a non-production
/// environment or silently drop `saved.read_only` (Round-5 P0 #4).
async fn resolve_effective_profile_posture(
    state: &AppState,
    req_profile_id: Option<Uuid>,
    req_environment: Option<EnvironmentTag>,
    req_read_only: Option<bool>,
) -> CairnResult<(EnvironmentTag, bool, EffectiveSecurityPolicy)> {
    let saved_opt = if let Some(pid) = req_profile_id {
        run_store_blocking(state.store.clone(), move |store| store.profiles().get(pid)).await?
    } else {
        None
    };

    let (effective_env, requested_ro) = match saved_opt {
        Some(saved) => {
            let env = if saved.environment.is_production() {
                EnvironmentTag::Production
            } else {
                req_environment.unwrap_or(saved.environment)
            };
            let ro = req_read_only.unwrap_or(false) || saved.read_only;
            (env, ro)
        }
        None => (
            req_environment.unwrap_or(EnvironmentTag::Development),
            req_read_only.unwrap_or(false),
        ),
    };

    let (effective_ro, policy) =
        resolve_effective_read_only(state, effective_env, requested_ro).await?;
    Ok((effective_env, effective_ro, policy))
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

pub(crate) async fn resolve_effective_security_policy_async(
    state: &AppState,
) -> CairnResult<EffectiveSecurityPolicy> {
    let store = state.store.clone();
    let policy_path_override = state.enterprise_policy_path.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store.settings().get()?;
        let enterprise =
            load_effective_enterprise_policy_fail_closed(policy_path_override.as_deref());
        Ok(EffectiveSecurityPolicy::resolve(
            &settings,
            enterprise.as_ref(),
        ))
    })
    .await
    .map_err(|e| CairnError::internal(format!("security policy worker task failed: {e}")))?
}

/// Extract normalized `(host_lowercase, Option<port>, Option<scheme_lowercase>)` from a bare
/// host, `host:port`, `[ipv6]:port`, or URI (`scheme://[userinfo@]host[:port]/...`).
fn extract_host_port_from_endpoint(raw: &str) -> Option<(String, Option<u16>, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }
    let (scheme, after_scheme) = if let Some(sep) = trimmed.find("://") {
        (
            Some(trimmed[..sep].to_ascii_lowercase()),
            &trimmed[sep + 3..],
        )
    } else {
        (None, trimmed)
    };

    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let mut authority = &after_scheme[..auth_end];
    if let Some(at_pos) = authority.rfind('@') {
        authority = &authority[at_pos + 1..];
    }
    let authority = authority.trim();
    if authority.is_empty() {
        return None;
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let close_idx = rest.find(']')?;
        let host = rest[..close_idx].to_ascii_lowercase();
        let after = &rest[close_idx + 1..];
        let port = if after.is_empty() {
            None
        } else {
            let port_str = after.strip_prefix(':')?;
            Some(port_str.parse::<u16>().ok()?)
        };
        return Some((host, port, scheme));
    }

    let colon_count = authority.bytes().filter(|&b| b == b':').count();
    if colon_count == 1 {
        let (h, p) = authority.split_once(':')?;
        let port = p.parse::<u16>().ok()?;
        return Some((h.to_ascii_lowercase(), Some(port), scheme));
    }

    Some((authority.to_ascii_lowercase(), None, scheme))
}

/// Extract all `(host_lowercase, Option<port>)` pairs from a single endpoint or comma-separated
/// seed list, failing closed if any non-empty element is malformed (prevents silent-drop bypasses).
fn extract_endpoints_strict(
    raw: &str,
    fallback_port: Option<u16>,
) -> CairnResult<Vec<(String, Option<u16>)>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(CairnError::invalid_input(
            "endpoint contains invalid whitespace or control characters",
        ));
    }

    if let Some(sep) = trimmed.find("://") {
        let after = &trimmed[sep + 3..];
        let auth_end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let mut auth = &after[..auth_end];
        if let Some(at_pos) = auth.rfind('@') {
            auth = &auth[at_pos + 1..];
        }
        if auth.contains(',') {
            let mut out = Vec::new();
            for part in auth.split(',') {
                let Some((h, p, _)) = extract_host_port_from_endpoint(part) else {
                    return Err(CairnError::invalid_input(format!(
                        "malformed endpoint entry in seed list: `{}`",
                        Redactor::redact(part)
                    )));
                };
                out.push((h, p.or(fallback_port)));
            }
            return Ok(out);
        }
    } else if trimmed.contains(',') {
        let mut out = Vec::new();
        for part in trimmed.split(',') {
            let Some((h, p, _)) = extract_host_port_from_endpoint(part) else {
                return Err(CairnError::invalid_input(format!(
                    "malformed endpoint entry in host list: `{}`",
                    Redactor::redact(part)
                )));
            };
            out.push((h, p.or(fallback_port)));
        }
        return Ok(out);
    }

    let Some((h, p, _)) = extract_host_port_from_endpoint(trimmed) else {
        return Err(CairnError::invalid_input(format!(
            "malformed endpoint: `{}`",
            Redactor::redact(trimmed)
        )));
    };
    Ok(vec![(h, p.or(fallback_port))])
}

fn extract_endpoints_from_str(raw: &str, fallback_port: Option<u16>) -> Vec<(String, Option<u16>)> {
    extract_endpoints_strict(raw, fallback_port).unwrap_or_default()
}

fn default_port_for_engine(engine: EngineId, tls_enabled: bool) -> Option<u16> {
    match engine {
        EngineId::Postgres => Some(5432),
        EngineId::CockroachDb => Some(26257),
        EngineId::Redshift => Some(5439),
        EngineId::Mysql | EngineId::MariaDb => Some(3306),
        EngineId::TiDb => Some(4000),
        EngineId::ClickHouse => Some(if tls_enabled { 8443 } else { 8123 }),
        EngineId::Cassandra => Some(9042),
        EngineId::SqlServer => Some(1433),
        EngineId::MongoDb => Some(27017),
        EngineId::Redis | EngineId::Valkey => Some(6379),
        EngineId::Memcached => Some(11211),
        EngineId::Elasticsearch => Some(9200),
        EngineId::CouchDb => Some(if tls_enabled { 6984 } else { 5984 }),
        EngineId::Libsql
        | EngineId::BigQuery
        | EngineId::CloudSpanner
        | EngineId::DynamoDb
        | EngineId::Snowflake
        | EngineId::Athena
        | EngineId::Oracle
        | EngineId::CosmosDb
        | EngineId::Firestore => Some(if tls_enabled { 443 } else { 80 }),
        EngineId::Sqlite | EngineId::DuckDb => None,
    }
}

/// Strictly parse MongoDB URI query parameters to determine `(tls_enabled, allow_invalid_certs)`
/// without substring bypasses (Round-5 P0 #2d & #5).
pub fn parse_mongo_uri_tls_flags(uri: &str, req_tls_enabled: bool) -> (bool, bool) {
    let trimmed = uri.trim();
    let is_srv = trimmed.to_ascii_lowercase().starts_with("mongodb+srv://");
    let mut tls_enabled = req_tls_enabled || is_srv;
    let mut allow_invalid_certs = false;

    if let Some(q_start) = trimmed.find('?') {
        let after_q = &trimmed[q_start + 1..];
        let query = match after_q.find('#') {
            Some(hash) => &after_q[..hash],
            None => after_q,
        };
        for pair in query.split('&') {
            let Some((raw_k, raw_v)) = pair.split_once('=') else {
                continue;
            };
            let k = raw_k.trim().to_ascii_lowercase();
            let v = raw_v.trim().to_ascii_lowercase();
            let is_true = matches!(v.as_str(), "true" | "1");
            let is_false = matches!(v.as_str(), "false" | "0");
            match k.as_str() {
                "tls" | "ssl" => {
                    if is_true {
                        tls_enabled = true;
                    } else if is_false {
                        tls_enabled = false;
                    }
                }
                "tlsallowinvalidcertificates"
                | "tlsallowinvalidhostnames"
                | "tlsinsecure"
                | "sslinvalidhostnameallowed"
                    if is_true =>
                {
                    allow_invalid_certs = true;
                }
                _ => {}
            }
        }
    }

    (tls_enabled, allow_invalid_certs)
}

fn redis_url_has_insecure_fragment(url: &str) -> bool {
    url.split_once('#')
        .is_some_and(|(_, frag)| frag.trim().eq_ignore_ascii_case("insecure"))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn is_loopback_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"mock://"))
    {
        return true;
    }
    match extract_endpoints_strict(trimmed, None) {
        Ok(endpoints) => {
            !endpoints.is_empty() && endpoints.iter().all(|(h, _)| is_loopback_host(h))
        }
        Err(_) => false,
    }
}

/// Returns `true` ONLY when an endpoint is omitted (official default) or uses `https://`
/// pointing strictly to `*.googleapis.com` without userinfo or control chars.
pub fn is_trusted_googleapis_endpoint(endpoint: Option<&str>) -> bool {
    let Some(raw) = endpoint.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if raw
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    let Some(sep) = raw.find("://") else {
        return false;
    };
    if !raw[..sep].eq_ignore_ascii_case("https") {
        return false;
    }
    let after = &raw[sep + 3..];
    let auth_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let auth = &after[..auth_end];
    if auth.contains('@') {
        return false;
    }
    let Some((host, _port, _scheme)) = extract_host_port_from_endpoint(raw) else {
        return false;
    };
    host == "googleapis.com" || host.ends_with(".googleapis.com")
}

fn enforce_air_gap_for_endpoint(
    effective_policy: &EffectiveSecurityPolicy,
    endpoint_opt: Option<&str>,
    engine_label: &str,
) -> CairnResult<()> {
    if !effective_policy.air_gapped {
        return Ok(());
    }
    let allowed = endpoint_opt.is_some_and(is_loopback_endpoint);
    if !allowed {
        return Err(CairnError::policy_denied(format!(
            "Air-Gapped mode blocks external-network {engine_label} connections (only loopback endpoints are allowed)"
        )));
    }
    Ok(())
}

/// Fail-closed Air-Gap check across all resolved target endpoints (Round-5 P0 #3).
fn enforce_air_gap_for_endpoints(
    effective_policy: &EffectiveSecurityPolicy,
    endpoints: &[(String, Option<u16>)],
    engine_label: &str,
) -> CairnResult<()> {
    if !effective_policy.air_gapped {
        return Ok(());
    }
    if endpoints.is_empty() || !endpoints.iter().all(|(h, _)| is_loopback_host(h)) {
        return Err(CairnError::policy_denied(format!(
            "Air-Gapped mode blocks external-network {engine_label} connections (only loopback endpoints are allowed)"
        )));
    }
    Ok(())
}

fn enforce_air_gap_for_ssh_opt(
    effective_policy: &EffectiveSecurityPolicy,
    ssh_opt: Option<&SshConnectInput>,
) -> CairnResult<()> {
    if !effective_policy.air_gapped {
        return Ok(());
    }
    if let Some(ssh) = ssh_opt {
        let ssh_endpoints =
            extract_endpoints_strict(&ssh.ssh_host, Some(ssh.ssh_port.unwrap_or(22)))?;
        enforce_air_gap_for_endpoints(effective_policy, &ssh_endpoints, "SSH bastion")?;
    }
    Ok(())
}

/// Enforce EnterprisePolicy `forbid_invalid_tls_certs` and permanently audit any connection
/// attempting `accept_invalid_certs = true` (M5).
async fn enforce_and_audit_tls_policy(
    state: &AppState,
    profile_id: Uuid,
    environment: EnvironmentTag,
    read_only: bool,
    engine: EngineId,
    effective_policy: &EffectiveSecurityPolicy,
    accept_invalid_certs: bool,
) -> CairnResult<()> {
    if !accept_invalid_certs {
        return Ok(());
    }
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    if effective_policy.forbid_invalid_tls_certs {
        let _ = state
            .audit
            .record(RedactedAuditEvent::new(
                &ctx,
                engine,
                "CONNECT tls.accept_invalid_certs=true",
                AuditOutcome::Denied,
                0,
                None,
                Some("TLS_CERT_VERIFICATION_REQUIRED".to_string()),
            ))
            .await;
        return Err(CairnError::policy_denied(
            "Enterprise security policy forbids disabling TLS certificate verification (acceptInvalidCerts)",
        ));
    }

    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            engine,
            "CONNECT tls.accept_invalid_certs=true (certificate verification bypassed)",
            AuditOutcome::Succeeded,
            0,
            None,
            None,
        ))
        .await;
    Ok(())
}

fn extract_saved_profile_endpoints(profile: &ConnectionConfig) -> Vec<(String, Option<u16>)> {
    let mut allowed = Vec::new();
    if let Some(host) = profile.host.as_deref() {
        allowed.extend(extract_endpoints_from_str(host, profile.port));
    }
    if let Some(raw_extra) = profile.extra_options_json.as_deref() {
        if let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(raw_extra)
        {
            for key in [
                "connectionUri",
                "endpointUrl",
                "emulatorHost",
                "emulatorUrl",
                "url",
                "host",
                "clusterNodes",
                "sentinelNodes",
                "nodes",
                "hosts",
            ] {
                match map.get(key) {
                    Some(serde_json::Value::String(s)) => {
                        allowed.extend(extract_endpoints_from_str(s, profile.port));
                    }
                    Some(serde_json::Value::Array(arr)) => {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                allowed.extend(extract_endpoints_from_str(s, profile.port));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    allowed
}

fn extract_saved_ssh_pin(profile: &ConnectionConfig) -> (Option<String>, Option<u16>) {
    if let Some(raw_extra) = profile.extra_options_json.as_deref() {
        if let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(raw_extra)
        {
            let host = map
                .get("sshHost")
                .or_else(|| map.get("ssh_host"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase());
            let port = map
                .get("sshPort")
                .or_else(|| map.get("ssh_port"))
                .and_then(|v| v.as_u64())
                .and_then(|n| u16::try_from(n).ok());
            if host.is_some() {
                return (host, port);
            }
        }
    }
    // Legacy compatibility: older profiles stored SSH bastion host[:port] in `file_path`.
    if profile.ssh_enabled && profile.engine != EngineId::Sqlite {
        if let Some(legacy) = profile.file_path.as_deref().map(str::trim) {
            if let Some((h, p, _)) = extract_host_port_from_endpoint(legacy) {
                return (Some(h), p);
            }
        }
    }
    (None, None)
}

fn extract_saved_tls_overrides(profile: &ConnectionConfig) -> (bool, Option<String>) {
    let Some(raw_extra) = profile.extra_options_json.as_deref() else {
        return (false, None);
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw_extra)
    else {
        return (false, None);
    };
    let accept_invalid = map
        .get("tlsAcceptInvalidCerts")
        .or_else(|| map.get("tls_accept_invalid_certs"))
        .or_else(|| map.get("acceptInvalidCerts"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ca_pem = map
        .get("tlsCaCertPem")
        .or_else(|| map.get("caCertPem"))
        .or_else(|| map.get("tls_ca_cert_pem"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (accept_invalid, ca_pem)
}

fn is_valid_aws_region_slug(region: &str) -> bool {
    let r = region.trim();
    !r.is_empty()
        && r.len() <= 32
        && r.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Structured target descriptor for H4 Keychain pinning verification (Round-5 P0 #2).
#[derive(Debug, Clone)]
pub struct KeychainPinCheck<'a> {
    pub profile_id: Uuid,
    pub engine: EngineId,
    pub target_endpoints: Vec<(String, Option<u16>)>,
    pub tls_enabled: bool,
    pub tls_accept_invalid_certs: bool,
    pub tls_ca_cert_pem: Option<&'a str>,
    pub region: Option<&'a str>,
    pub ssh_host: Option<&'a str>,
    pub ssh_port: Option<u16>,
    pub using_ssh_keychain: bool,
}

/// Verify H4 profile engine/host/port/TLS/CA/SSH pinning before permitting OS Keychain lookup.
///
/// Security invariants (Round-5 P0 #2):
/// - Requires exact `saved.engine == pin.engine`.
/// - Forbids TLS downgrade (`saved.tls_enabled == true -> false`), unpinned `acceptInvalidCerts`,
///   and unpinned custom CA PEMs.
/// - Requires exact host + resolved default port match (`sp == rp`).
/// - When `allowed.is_empty()` (default cloud endpoints), allows ONLY exact engine service FQDNs
///   (`spanner.googleapis.com`, `bigquery.googleapis.com`, `dynamodb.<region>.amazonaws.com`),
///   NEVER wildcard `*.amazonaws.com` or URI-less non-cloud engines.
/// - Fails closed on SSH whenever `pin.ssh_host.is_some() || pin.using_ssh_keychain`.
pub async fn verify_profile_pinning_for_keychain(
    state: &AppState,
    pin: &KeychainPinCheck<'_>,
) -> CairnResult<bool> {
    let pid = pin.profile_id;
    let saved_opt =
        run_store_blocking(state.store.clone(), move |store| store.profiles().get(pid)).await?;

    let Some(saved) = saved_opt else {
        return Ok(false);
    };

    if saved.engine != pin.engine {
        return Err(CairnError::policy_denied(
            "Keychain credential lookup denied: target engine does not match saved profile",
        ));
    }

    if saved.tls_enabled && !pin.tls_enabled {
        return Err(CairnError::policy_denied(
            "Keychain credential lookup denied: cannot downgrade TLS (saved profile requires tlsEnabled=true)",
        ));
    }

    let (saved_accept_invalid, saved_ca_pem) = extract_saved_tls_overrides(&saved);
    if pin.tls_accept_invalid_certs && !saved_accept_invalid {
        return Err(CairnError::policy_denied(
            "Keychain credential lookup denied: acceptInvalidCerts is not pinned on saved profile",
        ));
    }
    if let Some(req_ca) = pin.tls_ca_cert_pem.map(str::trim).filter(|s| !s.is_empty()) {
        if saved_ca_pem.as_deref() != Some(req_ca) {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: custom CA certificate does not match saved profile",
            ));
        }
    }

    let saved_default_port = default_port_for_engine(saved.engine, saved.tls_enabled);
    let req_default_port = default_port_for_engine(pin.engine, pin.tls_enabled);

    let allowed = extract_saved_profile_endpoints(&saved);
    if !allowed.is_empty() {
        if pin.target_endpoints.is_empty() {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: target host is required for pinned profile",
            ));
        }
        for (req_host, req_port) in &pin.target_endpoints {
            let eff_req_port = (*req_port).or(req_default_port);
            let matched = allowed.iter().any(|(saved_host, saved_port)| {
                let eff_saved_port = (*saved_port).or(saved_default_port);
                saved_host.eq_ignore_ascii_case(req_host) && eff_saved_port == eff_req_port
            });
            if !matched {
                return Err(CairnError::policy_denied(
                    "Keychain credential lookup denied: target host or port does not match saved profile",
                ));
            }
        }
    } else {
        // Default cloud endpoints (no explicit host on saved profile): strictly exact service FQDNs only!
        let exact_cloud_ok = match saved.engine {
            EngineId::CloudSpanner => pin.target_endpoints.iter().all(|(h, p)| {
                h.eq_ignore_ascii_case("spanner.googleapis.com") && p.unwrap_or(443) == 443
            }),
            EngineId::BigQuery => pin.target_endpoints.iter().all(|(h, p)| {
                h.eq_ignore_ascii_case("bigquery.googleapis.com") && p.unwrap_or(443) == 443
            }),
            EngineId::DynamoDb => {
                if pin.target_endpoints.is_empty() {
                    true
                } else if let Some(reg) = pin
                    .region
                    .map(str::trim)
                    .filter(|r| is_valid_aws_region_slug(r))
                {
                    let std_host = format!("dynamodb.{reg}.amazonaws.com");
                    let fips_host = format!("dynamodb-fips.{reg}.amazonaws.com");
                    pin.target_endpoints.iter().all(|(h, p)| {
                        (h.eq_ignore_ascii_case(&std_host) || h.eq_ignore_ascii_case(&fips_host))
                            && p.unwrap_or(443) == 443
                    })
                } else {
                    false
                }
            }
            EngineId::Athena => {
                if pin.target_endpoints.is_empty() {
                    true
                } else if let Some(reg) = pin
                    .region
                    .map(str::trim)
                    .filter(|r| is_valid_aws_region_slug(r))
                {
                    let std_host = format!("athena.{reg}.amazonaws.com");
                    let fips_host = format!("athena-fips.{reg}.amazonaws.com");
                    pin.target_endpoints.iter().all(|(h, p)| {
                        (h.eq_ignore_ascii_case(&std_host) || h.eq_ignore_ascii_case(&fips_host))
                            && p.unwrap_or(443) == 443
                    })
                } else {
                    false
                }
            }
            EngineId::Firestore => pin.target_endpoints.iter().all(|(h, p)| {
                h.eq_ignore_ascii_case("firestore.googleapis.com") && p.unwrap_or(443) == 443
            }),
            EngineId::Snowflake => {
                if let Some(acct) = saved
                    .cloud_auth
                    .as_ref()
                    .and_then(|c| c.snowflake_account.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let expected_host = if acct.contains('.') {
                        if acct
                            .to_ascii_lowercase()
                            .ends_with(".snowflakecomputing.com")
                        {
                            acct.to_ascii_lowercase()
                        } else {
                            format!("{}.snowflakecomputing.com", acct.to_ascii_lowercase())
                        }
                    } else {
                        format!("{}.snowflakecomputing.com", acct.to_ascii_lowercase())
                    };
                    pin.target_endpoints.is_empty()
                        || pin.target_endpoints.iter().all(|(h, p)| {
                            h.eq_ignore_ascii_case(&expected_host) && p.unwrap_or(443) == 443
                        })
                } else {
                    false
                }
            }
            _ => false,
        };
        if !exact_cloud_ok {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: target host does not match saved profile service endpoint",
            ));
        }
    }

    if pin.ssh_host.is_some() || pin.using_ssh_keychain {
        let (saved_ssh_host, saved_ssh_port) = extract_saved_ssh_pin(&saved);
        let Some(expected_host) = saved_ssh_host.filter(|_| saved.ssh_enabled) else {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: SSH bastion host is not pinned on saved profile",
            ));
        };
        let actual_host = pin
            .ssh_host
            .map(str::trim)
            .map(|h| h.trim_start_matches('[').trim_end_matches(']'))
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if actual_host != expected_host.trim_start_matches('[').trim_end_matches(']') {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: SSH host does not match saved profile",
            ));
        }
        if saved_ssh_port.unwrap_or(22) != pin.ssh_port.unwrap_or(22) {
            return Err(CairnError::policy_denied(
                "Keychain credential lookup denied: SSH port does not match saved profile",
            ));
        }
    }

    Ok(true)
}

fn normalized_profile_endpoints_set(profile: &ConnectionConfig) -> Vec<(String, Option<u16>)> {
    let default_port = default_port_for_engine(profile.engine, profile.tls_enabled);
    let mut eps: Vec<(String, Option<u16>)> = extract_saved_profile_endpoints(profile)
        .into_iter()
        .map(|(h, p)| (h.to_ascii_lowercase(), p.or(default_port)))
        .collect();
    eps.sort();
    eps.dedup();
    eps
}

/// Returns `true` when updating `old` -> `new` alters a security-critical target attribute
/// (engine, host/port endpoints, SSH bastion, TLS downgrade, CA/invalid-cert relaxation, or
/// Production downgrade), requiring OS Keychain purge for `profile_id` (Round-5 P0 #1).
fn profile_security_target_changed(old: &ConnectionConfig, new: &ConnectionConfig) -> bool {
    if old.engine != new.engine {
        return true;
    }
    if old.tls_enabled && !new.tls_enabled {
        return true;
    }
    if old.environment.is_production() && !new.environment.is_production() {
        return true;
    }
    if normalized_profile_endpoints_set(old) != normalized_profile_endpoints_set(new) {
        return true;
    }
    if old.ssh_enabled != new.ssh_enabled
        || extract_saved_ssh_pin(old) != extract_saved_ssh_pin(new)
    {
        return true;
    }
    let (old_invalid, old_ca) = extract_saved_tls_overrides(old);
    let (new_invalid, new_ca) = extract_saved_tls_overrides(new);
    (!old_invalid && new_invalid) || old_ca != new_ca
}

fn resolve_sql_dialect(raw: Option<&str>) -> SqlDialect {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("postgres" | "postgresql" | "cockroach_db" | "cockroachdb" | "redshift") => {
            SqlDialect::Postgres
        }
        Some("mysql" | "maria_db" | "mariadb" | "ti_db" | "tidb") => SqlDialect::Mysql,
        Some("sqlite" | "libsql" | "turso") => SqlDialect::Sqlite,
        Some("spanner_google_sql" | "cloud_spanner" | "google_sql") => SqlDialect::SpannerGoogleSql,
        Some("click_house" | "clickhouse") => SqlDialect::ClickHouse,
        Some("big_query" | "bigquery") => SqlDialect::BigQuery,
        Some("cql" | "cassandra" | "scylladb") => SqlDialect::Cql,
        Some("t_sql" | "tsql" | "sql_server" | "mssql") => SqlDialect::TSql,
        Some("duck_db" | "duckdb") => SqlDialect::DuckDb,
        Some("snowflake") => SqlDialect::Snowflake,
        Some("athena") => SqlDialect::Athena,
        Some("oracle" | "ords") => SqlDialect::Oracle,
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
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(CairnError::invalid_input(
            "SSH host must be non-empty and free of whitespace or control characters",
        ));
    }
    if trimmed.starts_with('[') {
        let Some(close) = trimmed.find(']') else {
            return Err(CairnError::invalid_input(
                "malformed bracketed IPv6 SSH host",
            ));
        };
        let after = &trimmed[close + 1..];
        if after.is_empty() {
            return Ok(format!("{trimmed}:{}", port.unwrap_or(22)));
        }
        if let Some(p_str) = after.strip_prefix(':') {
            let parsed = p_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input("invalid SSH port"))?;
            let final_port = port.unwrap_or(parsed);
            return Ok(format!("{}:{final_port}", &trimmed[..=close]));
        }
        return Err(CairnError::invalid_input(
            "malformed bracketed IPv6 SSH host",
        ));
    }
    // Bare IPv6 address (contains multiple colons) MUST be bracketed before appending `:port`.
    if trimmed.bytes().filter(|&b| b == b':').count() >= 2 {
        return Ok(format!("[{trimmed}]:{}", port.unwrap_or(22)));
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

async fn resolve_password_pinned(
    state: &AppState,
    profile_id: Option<Uuid>,
    inline: Option<String>,
    kind: CredentialKind,
    keychain_allowed: bool,
) -> CairnResult<Option<SecretString>> {
    if let Some(pw) = inline.filter(|s| !s.is_empty()) {
        return Ok(Some(SecretString::new(pw)));
    }
    if !keychain_allowed {
        return Ok(None);
    }
    let Some(pid) = profile_id else {
        return Ok(None);
    };
    state.credentials.resolve_secret(pid, kind).await
}

#[allow(clippy::too_many_arguments)]
async fn maybe_open_ssh_tunnel(
    state: &AppState,
    req_profile_id: Option<Uuid>,
    engine: EngineId,
    effective_policy: &EffectiveSecurityPolicy,
    ssh_opt: Option<SshConnectInput>,
    target_host: &str,
    target_port: u16,
    tls: &TlsConfig,
    timeout_cap: Option<Duration>,
) -> CairnResult<Option<SshTunnelHandle>> {
    let Some(ssh) = ssh_opt else {
        return Ok(None);
    };

    // Round-5 P0 #3: Air-Gapped mode blocks non-loopback SSH bastions & non-loopback targets.
    let ssh_endpoints = extract_endpoints_strict(&ssh.ssh_host, Some(ssh.ssh_port.unwrap_or(22)))?;
    enforce_air_gap_for_endpoints(effective_policy, &ssh_endpoints, "SSH bastion")?;
    let target_endpoints = extract_endpoints_strict(target_host, Some(target_port))?;
    enforce_air_gap_for_endpoints(effective_policy, &target_endpoints, "SSH target")?;

    let needs_ssh_keychain = req_profile_id.is_some()
        && (ssh.private_key_pem.as_deref().is_none_or(str::is_empty)
            || ssh.passphrase.as_deref().is_none_or(str::is_empty))
        && ssh.password.as_deref().is_none_or(str::is_empty);

    let ssh_keychain_allowed = if let Some(pid) = req_profile_id.filter(|_| needs_ssh_keychain) {
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine,
                target_endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: Some(&ssh.ssh_host),
                ssh_port: ssh.ssh_port,
                using_ssh_keychain: true,
            },
        )
        .await?
    } else {
        false
    };

    let auth = if let Some(key_pem) = resolve_password_pinned(
        state,
        req_profile_id,
        ssh.private_key_pem,
        CredentialKind::SshPrivateKey,
        ssh_keychain_allowed,
    )
    .await?
    {
        let passphrase = resolve_password_pinned(
            state,
            req_profile_id,
            ssh.passphrase,
            CredentialKind::SshPassphrase,
            ssh_keychain_allowed,
        )
        .await?;
        SshAuth::PrivateKeyPem {
            key_pem,
            passphrase,
        }
    } else if let Some(pw) = resolve_password_pinned(
        state,
        req_profile_id,
        ssh.password,
        CredentialKind::SshPassword,
        ssh_keychain_allowed,
    )
    .await?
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

    let connect_timeout =
        clamp_timeout(Some(15_000), timeout_cap).unwrap_or(Duration::from_secs(15));

    let tunnel = SshTunnelHandle::open(
        SshTunnelConfig {
            ssh_host: ssh.ssh_host,
            ssh_port: ssh.ssh_port.unwrap_or(22),
            username: ssh.username,
            auth,
            target_host: target_host.to_string(),
            target_port,
            connect_timeout,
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

pub(crate) async fn lookup_connection(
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

/// Resolve a canonicalized-best-effort path for internal metadata DB protection (L1).
fn resolve_comparable_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            return canon_parent.join(name);
        }
    }
    path.to_path_buf()
}

/// Returns `true` when `candidate` points to cairn's internal `<data_dir>/cairn.sqlite`
/// (or its `-wal`/`-shm`/`-journal` sidecars) so user SQL connections can never tamper with app
/// settings, SSH known hosts, or audit history (L1 / Round-5 P0 #6).
pub fn is_internal_cairn_store_path(candidate: &Path, data_dir: &Path) -> bool {
    let cmp_candidate = resolve_comparable_path(candidate);
    for fname in [
        "cairn.sqlite",
        "cairn.sqlite-wal",
        "cairn.sqlite-shm",
        "cairn.sqlite-journal",
    ] {
        let protected = resolve_comparable_path(&data_dir.join(fname));
        #[cfg(windows)]
        {
            if cmp_candidate
                .to_string_lossy()
                .eq_ignore_ascii_case(&protected.to_string_lossy())
            {
                return true;
            }
        }
        #[cfg(not(windows))]
        {
            if cmp_candidate == protected {
                return true;
            }
        }
    }
    false
}

/// Reject symlinks, Windows NTFS reparse points, and non-regular files (directories, FIFOs,
/// sockets, devices) for a user-selected SQLite database path and its `-wal`/`-shm`/`-journal`
/// sidecars (Round-5 P0 #6).
fn reject_sqlite_symlink_or_non_regular(path: &Path) -> CairnResult<()> {
    let check_one = |p: &Path, label: &str| -> CairnResult<()> {
        match std::fs::symlink_metadata(p) {
            Ok(meta) => {
                if is_symlink_or_reparse_point(&meta) {
                    return Err(CairnError::policy_denied(format!(
                        "refusing to open symlinked SQLite {label} `{}`",
                        p.display()
                    )));
                }
                if !meta.file_type().is_file() {
                    return Err(CairnError::policy_denied(format!(
                        "refusing to open non-regular file as SQLite {label} `{}`",
                        p.display()
                    )));
                }
                Ok(())
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CairnError::io(err)),
        }
    };

    check_one(path, "database file")?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut os = path.as_os_str().to_os_string();
        os.push(suffix);
        let sidecar = PathBuf::from(os);
        check_one(&sidecar, "sidecar file")?;
    }
    Ok(())
}

struct BuiltDriver {
    driver: Arc<dyn DataSourceDriver>,
    profile_id: Uuid,
    environment: EnvironmentTag,
    read_only: bool,
    tls_active: bool,
    ssh_active: bool,
}

fn clamp_timeout(ms: Option<u64>, override_cap: Option<Duration>) -> Option<Duration> {
    let requested = ms.map(Duration::from_millis);
    match (requested, override_cap) {
        (Some(req), Some(cap)) => Some(req.min(cap)),
        (Some(req), None) => Some(req),
        (None, Some(cap)) => Some(cap),
        (None, None) => None,
    }
}

async fn build_sqlite_driver(
    state: &AppState,
    req: ConnectSqliteRequest,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, _policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let spill_dir = Some(state.spill_dir.clone());

    let normalized = req.file_path.as_deref().map(normalize_sqlite_path);
    let driver = match normalized.as_deref() {
        None | Some("") | Some(":memory:") => SqliteDriver::open_in_memory(read_only, spill_dir)?,
        Some(path) => {
            let path_buf = PathBuf::from(path);
            let data_dir = state.resolve_data_dir();
            tokio::task::spawn_blocking(move || -> CairnResult<SqliteDriver> {
                if is_internal_cairn_store_path(&path_buf, &data_dir) {
                    return Err(CairnError::policy_denied(
                        "opening cairn's internal metadata database (`cairn.sqlite`) as a user connection is forbidden",
                    ));
                }
                if let Some(parent) = path_buf.parent().filter(|p| !p.as_os_str().is_empty()) {
                    if !parent.exists() {
                        return Err(CairnError::invalid_input(format!(
                            "parent directory `{}` does not exist; create the folder first or choose an existing directory",
                            parent.display()
                        )));
                    }
                }
                reject_sqlite_symlink_or_non_regular(&path_buf)?;
                SqliteDriver::open_file(&path_buf, read_only, spill_dir)
            })
            .await
            .map_err(|e| CairnError::internal(format!("SQLite open worker task failed: {e}")))??
        }
    };

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: false,
        ssh_active: false,
    })
}

pub async fn connect_sqlite_impl(
    state: &AppState,
    req: ConnectSqliteRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_sqlite_driver(state, req).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

fn has_active_cloud_iam(cloud_auth: Option<&CloudAuthConfig>) -> bool {
    cloud_auth.is_some_and(|c| c.auth_mode != CloudAuthMode::None)
}

async fn resolve_effective_cloud_auth(
    state: &AppState,
    req_profile_id: Option<Uuid>,
    req_cloud_auth: Option<CloudAuthConfig>,
) -> CairnResult<Option<CloudAuthConfig>> {
    if let Some(ca) = req_cloud_auth.filter(|c| !c.is_empty()) {
        return Ok(Some(ca));
    }
    let Some(pid) = req_profile_id else {
        return Ok(None);
    };
    let saved =
        run_store_blocking(state.store.clone(), move |store| store.profiles().get(pid)).await?;
    Ok(saved.and_then(|p| p.cloud_auth).filter(|c| !c.is_empty()))
}

async fn build_postgres_driver(
    state: &AppState,
    req: ConnectPostgresRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let engine = match req.engine.unwrap_or(EngineId::Postgres) {
        EngineId::Postgres | EngineId::CockroachDb | EngineId::Redshift => {
            req.engine.unwrap_or(EngineId::Postgres)
        }
        other => {
            return Err(CairnError::invalid_input(format!(
                "connect_postgres supports postgres, cockroach_db, or redshift (got {other:?})"
            )));
        }
    };
    let default_port = match engine {
        EngineId::CockroachDb => 26257,
        EngineId::Redshift => 5439,
        _ => 5432,
    };
    let port = req.port.unwrap_or(default_port);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());
    let tls = req.tls.unwrap_or_else(|| {
        let mut cfg = TlsConfig::default();
        if engine == EngineId::Redshift || cloud_iam_active {
            cfg.enabled = true;
        }
        cfg
    });

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "PostgreSQL")?;
    enforce_air_gap_for_ssh_opt(&effective_policy, req.ssh.as_ref())?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        engine,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_db_keychain = req.profile_id.is_some()
        && (req.password.as_deref().is_none_or(str::is_empty) || cloud_iam_active);
    let db_keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_db_keychain) {
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine,
                target_endpoints: endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: req.ssh.as_ref().map(|s| s.ssh_host.as_str()),
                ssh_port: req.ssh.as_ref().and_then(|s| s.ssh_port),
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let mut password = resolve_password_pinned(
        state,
        req.profile_id,
        req.password,
        CredentialKind::DatabasePassword,
        db_keychain_allowed,
    )
    .await?;

    let mut used_session_token = false;
    if let Some(handle) = req
        .azure_session_token_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let token = state.resolve_azure_session_token(handle).ok_or_else(|| {
            CairnError::auth_failed(
                "Microsoft Entra ID session token has expired or is invalid; sign in again",
            )
        })?;
        password = Some(token);
        used_session_token = true;
    }

    let tls_active = tls.enabled;
    let ssh_active = req.ssh.is_some();
    let tunnel = maybe_open_ssh_tunnel(
        state,
        req.profile_id,
        engine,
        &effective_policy,
        req.ssh,
        &req.host,
        port,
        &tls,
        timeout_cap,
    )
    .await?;

    let opts = PostgresConnectOptions {
        engine,
        host: req.host.clone(),
        port,
        database: req.database.clone(),
        username: req.username.clone(),
        password,
        read_only,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
    };

    let driver = if cloud_iam_active && !used_session_token {
        let fallback = db_keychain_allowed.then(|| Arc::clone(&state.credentials));
        let cred_overlay = InlineOverlayCredentialProvider::new(fallback)
            .with_secret_opt(CredentialKind::AwsAccessKeyId, req.aws_access_key_id)
            .with_secret_opt(
                CredentialKind::AwsSecretAccessKey,
                req.aws_secret_access_key,
            )
            .with_secret_opt(CredentialKind::AwsSessionToken, req.aws_session_token)
            .with_secret_opt(
                CredentialKind::GcpServiceAccountJson,
                req.gcp_service_account_json,
            )
            .with_secret_opt(CredentialKind::AzureClientSecret, req.azure_client_secret);
        let cfg = ConnectionConfig {
            profile_id,
            name: req.host.clone(),
            engine,
            environment,
            read_only,
            host: Some(req.host),
            port: Some(port),
            database: Some(req.database),
            username: Some(req.username),
            file_path: None,
            tls_enabled: tls_active,
            ssh_enabled: ssh_active,
            extra_options_json: None,
            cloud_auth: effective_cloud_auth,
        };
        let runtime = CloudIamRuntimeOptions {
            air_gapped: effective_policy.air_gapped,
            token_cache: Some(Arc::clone(&state.cloud_tokens)),
            ..CloudIamRuntimeOptions::default()
        };
        let cancel = CancellationToken::new();
        PostgresDriver::connect_with_cloud_iam(opts, &cfg, &cred_overlay, &runtime, tunnel, &cancel)
            .await
            .map_err(redact_cairn_error)?
    } else {
        PostgresDriver::connect(opts, tunnel).await?
    };

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active,
    })
}

pub async fn connect_postgres_impl(
    state: &AppState,
    req: ConnectPostgresRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_postgres_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_mysql_driver(
    state: &AppState,
    req: ConnectMysqlRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let engine = match req.engine.unwrap_or(EngineId::Mysql) {
        EngineId::Mysql | EngineId::MariaDb | EngineId::TiDb => {
            req.engine.unwrap_or(EngineId::Mysql)
        }
        other => {
            return Err(CairnError::invalid_input(format!(
                "connect_mysql supports mysql, maria_db, or ti_db (got {other:?})"
            )));
        }
    };
    let default_port = if engine == EngineId::TiDb { 4000 } else { 3306 };
    let port = req.port.unwrap_or(default_port);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());
    let tls = req.tls.unwrap_or_else(|| {
        let mut cfg = TlsConfig::default();
        if cloud_iam_active {
            cfg.enabled = true;
        }
        cfg
    });

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "MySQL / MariaDB / TiDB")?;
    enforce_air_gap_for_ssh_opt(&effective_policy, req.ssh.as_ref())?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        engine,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_db_keychain = req.profile_id.is_some()
        && (req.password.as_deref().is_none_or(str::is_empty) || cloud_iam_active);
    let db_keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_db_keychain) {
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine,
                target_endpoints: endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: req.ssh.as_ref().map(|s| s.ssh_host.as_str()),
                ssh_port: req.ssh.as_ref().and_then(|s| s.ssh_port),
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let mut password = resolve_password_pinned(
        state,
        req.profile_id,
        req.password,
        CredentialKind::DatabasePassword,
        db_keychain_allowed,
    )
    .await?;

    let mut used_session_token = false;
    if let Some(handle) = req
        .azure_session_token_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let token = state.resolve_azure_session_token(handle).ok_or_else(|| {
            CairnError::auth_failed(
                "Microsoft Entra ID session token has expired or is invalid; sign in again",
            )
        })?;
        password = Some(token);
        used_session_token = true;
    }

    let tls_active = tls.enabled;
    let ssh_active = req.ssh.is_some();
    let tunnel = maybe_open_ssh_tunnel(
        state,
        req.profile_id,
        engine,
        &effective_policy,
        req.ssh,
        &req.host,
        port,
        &tls,
        timeout_cap,
    )
    .await?;

    let opts = MysqlConnectOptions {
        engine,
        host: req.host.clone(),
        port,
        database: req.database.clone(),
        username: req.username.clone(),
        password,
        read_only,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
    };

    let driver = if cloud_iam_active && !used_session_token {
        let fallback = db_keychain_allowed.then(|| Arc::clone(&state.credentials));
        let cred_overlay = InlineOverlayCredentialProvider::new(fallback)
            .with_secret_opt(CredentialKind::AwsAccessKeyId, req.aws_access_key_id)
            .with_secret_opt(
                CredentialKind::AwsSecretAccessKey,
                req.aws_secret_access_key,
            )
            .with_secret_opt(CredentialKind::AwsSessionToken, req.aws_session_token)
            .with_secret_opt(
                CredentialKind::GcpServiceAccountJson,
                req.gcp_service_account_json,
            )
            .with_secret_opt(CredentialKind::AzureClientSecret, req.azure_client_secret);
        let cfg = ConnectionConfig {
            profile_id,
            name: req.host.clone(),
            engine,
            environment,
            read_only,
            host: Some(req.host),
            port: Some(port),
            database: req.database,
            username: Some(req.username),
            file_path: None,
            tls_enabled: tls_active,
            ssh_enabled: ssh_active,
            extra_options_json: None,
            cloud_auth: effective_cloud_auth,
        };
        let runtime = CloudIamRuntimeOptions {
            air_gapped: effective_policy.air_gapped,
            token_cache: Some(Arc::clone(&state.cloud_tokens)),
            ..CloudIamRuntimeOptions::default()
        };
        let cancel = CancellationToken::new();
        MysqlDriver::connect_with_cloud_iam(opts, &cfg, &cred_overlay, &runtime, tunnel, &cancel)
            .await
            .map_err(redact_cairn_error)?
    } else {
        MysqlDriver::connect(opts, tunnel).await?
    };

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active,
    })
}

pub async fn connect_mysql_impl(
    state: &AppState,
    req: ConnectMysqlRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_mysql_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_clickhouse_driver(
    state: &AppState,
    req: ConnectClickhouseRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let tls = req.tls.unwrap_or_default();
    let port = req.port.unwrap_or(if tls.enabled { 8443 } else { 8123 });

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "ClickHouse")?;
    enforce_air_gap_for_ssh_opt(&effective_policy, req.ssh.as_ref())?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::ClickHouse,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_db_keychain =
        req.profile_id.is_some() && req.password.as_deref().is_none_or(str::is_empty);
    let db_keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_db_keychain) {
        if !tls.enabled && !is_loopback_host(&req.host) && req.ssh.is_none() {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain ClickHouse credentials over plaintext HTTP to a non-loopback host (enable TLS or SSH tunnel)",
            ));
        }
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::ClickHouse,
                target_endpoints: endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: req.ssh.as_ref().map(|s| s.ssh_host.as_str()),
                ssh_port: req.ssh.as_ref().and_then(|s| s.ssh_port),
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let password = resolve_password_pinned(
        state,
        req.profile_id,
        req.password,
        CredentialKind::DatabasePassword,
        db_keychain_allowed,
    )
    .await?;
    let tls_active = tls.enabled;
    let ssh_active = req.ssh.is_some();
    let tunnel = maybe_open_ssh_tunnel(
        state,
        req.profile_id,
        EngineId::ClickHouse,
        &effective_policy,
        req.ssh,
        &req.host,
        port,
        &tls,
        timeout_cap,
    )
    .await?;

    let driver = ClickHouseDriver::connect(
        ClickHouseConnectOptions {
            host: req.host,
            port,
            database: req.database,
            username: req
                .username
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| "default".to_string()),
            password,
            read_only,
            tls,
            spill_dir: Some(state.spill_dir.clone()),
            connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
            io_timeout: clamp_timeout(req.io_timeout_ms, timeout_cap),
        },
        tunnel,
    )
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active,
    })
}

pub async fn connect_clickhouse_impl(
    state: &AppState,
    req: ConnectClickhouseRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_clickhouse_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_bigquery_driver(
    state: &AppState,
    req: ConnectBigqueryRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: true,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(
        &effective_policy,
        req.endpoint_url.as_deref(),
        "Google BigQuery",
    )?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::BigQuery,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let is_local = req
        .endpoint_url
        .as_deref()
        .is_some_and(is_loopback_endpoint);
    let trusted_gcp = is_trusted_googleapis_endpoint(req.endpoint_url.as_deref());
    let has_inline_token = req.access_token.as_deref().is_some_and(|s| !s.is_empty());

    if has_inline_token && !trusted_gcp && !is_local {
        return Err(CairnError::policy_denied(
            "refusing to transmit Google BigQuery OAuth2 access token to untrusted or plaintext endpoint",
        ));
    }

    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());

    let mut keychain_allowed = false;
    let access_token = if has_inline_token {
        req.access_token
            .filter(|s| !s.is_empty())
            .map(SecretString::new)
    } else if let Some(pid) = req.profile_id {
        if is_local {
            None
        } else if !trusted_gcp {
            return Err(CairnError::policy_denied(
                "refusing to forward OS Keychain CloudCredential to plaintext or non-googleapis.com BigQuery endpoint",
            ));
        } else {
            let endpoints = match req
                .endpoint_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(ep) => extract_endpoints_strict(ep, None)?,
                None => Vec::new(),
            };
            keychain_allowed = verify_profile_pinning_for_keychain(
                state,
                &KeychainPinCheck {
                    profile_id: pid,
                    engine: EngineId::BigQuery,
                    target_endpoints: endpoints,
                    tls_enabled: true,
                    tls_accept_invalid_certs: tls.accept_invalid_certs,
                    tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                    region: None,
                    ssh_host: None,
                    ssh_port: None,
                    using_ssh_keychain: false,
                },
            )
            .await?;
            resolve_password_pinned(
                state,
                Some(pid),
                None,
                CredentialKind::CloudCredential,
                keychain_allowed,
            )
            .await?
        }
    } else {
        None
    };

    let tls_active = !is_local
        || req
            .endpoint_url
            .as_deref()
            .is_some_and(|u| u.trim().to_ascii_lowercase().starts_with("https://"));

    let opts = BigQueryConnectOptions {
        project_id: req.project_id.clone(),
        dataset: req.dataset.clone(),
        location: req.location,
        access_token: access_token.clone(),
        endpoint_url: req.endpoint_url.clone(),
        maximum_bytes_billed: req.maximum_bytes_billed,
        read_only,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: clamp_timeout(req.io_timeout_ms, timeout_cap),
    };

    let has_inline_sa = req
        .gcp_service_account_json
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let driver = if access_token.is_none() && !is_local && (cloud_iam_active || has_inline_sa) {
        if !trusted_gcp {
            return Err(CairnError::policy_denied(
                "refusing to transmit GCP Cloud IAM OAuth2 token to untrusted or plaintext BigQuery endpoint",
            ));
        }
        let fallback = keychain_allowed.then(|| Arc::clone(&state.credentials));
        let cred_overlay = InlineOverlayCredentialProvider::new(fallback).with_secret_opt(
            CredentialKind::GcpServiceAccountJson,
            req.gcp_service_account_json,
        );
        let effective_ca = effective_cloud_auth.unwrap_or(CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpAdc,
            gcp_project_id: Some(req.project_id.clone()),
            ..CloudAuthConfig::default()
        });
        let cfg = ConnectionConfig {
            profile_id,
            name: req.project_id.clone(),
            engine: EngineId::BigQuery,
            environment,
            read_only,
            host: req.endpoint_url,
            port: Some(443),
            database: req.dataset,
            username: None,
            file_path: None,
            tls_enabled: tls_active,
            ssh_enabled: false,
            extra_options_json: None,
            cloud_auth: Some(effective_ca),
        };
        let runtime = CloudIamRuntimeOptions {
            air_gapped: effective_policy.air_gapped,
            token_cache: Some(Arc::clone(&state.cloud_tokens)),
            ..CloudIamRuntimeOptions::default()
        };
        let cancel = CancellationToken::new();
        BigQueryDriver::connect_with_cloud_iam(opts, &cfg, &cred_overlay, &runtime, &cancel)
            .await
            .map_err(redact_cairn_error)?
    } else {
        BigQueryDriver::connect(opts).await?
    };

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active: false,
    })
}

pub async fn connect_bigquery_impl(
    state: &AppState,
    req: ConnectBigqueryRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_bigquery_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_libsql_driver(
    state: &AppState,
    req: ConnectLibsqlRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let url_lower = req.url.trim().to_ascii_lowercase();
    let is_https = url_lower.starts_with("https://") || url_lower.starts_with("libsql://");
    let is_local = is_loopback_endpoint(&req.url);
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(&effective_policy, Some(&req.url), "LibSQL / Turso")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Libsql,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_token_keychain =
        req.profile_id.is_some() && req.auth_token.as_deref().is_none_or(str::is_empty);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_token_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain LibSQL API token over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = extract_endpoints_strict(&req.url, None)?;
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Libsql,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let auth_token = resolve_password_pinned(
        state,
        req.profile_id,
        req.auth_token,
        CredentialKind::ApiToken,
        keychain_allowed,
    )
    .await?;

    let driver = LibsqlDriver::connect(LibsqlConnectOptions {
        url: req.url,
        auth_token,
        read_only,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: clamp_timeout(req.io_timeout_ms, timeout_cap),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_libsql_impl(
    state: &AppState,
    req: ConnectLibsqlRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_libsql_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_cassandra_driver(
    state: &AppState,
    req: ConnectCassandraRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let port = req.port.unwrap_or(9042);
    let tls = req.tls.unwrap_or_default();

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "Cassandra / ScyllaDB")?;
    enforce_air_gap_for_ssh_opt(&effective_policy, req.ssh.as_ref())?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Cassandra,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_db_keychain =
        req.profile_id.is_some() && req.password.as_deref().is_none_or(str::is_empty);
    let db_keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_db_keychain) {
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Cassandra,
                target_endpoints: endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: req.ssh.as_ref().map(|s| s.ssh_host.as_str()),
                ssh_port: req.ssh.as_ref().and_then(|s| s.ssh_port),
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let password = resolve_password_pinned(
        state,
        req.profile_id,
        req.password,
        CredentialKind::DatabasePassword,
        db_keychain_allowed,
    )
    .await?;
    let tls_active = tls.enabled;
    let ssh_active = req.ssh.is_some();
    let tunnel = maybe_open_ssh_tunnel(
        state,
        req.profile_id,
        EngineId::Cassandra,
        &effective_policy,
        req.ssh,
        &req.host,
        port,
        &tls,
        timeout_cap,
    )
    .await?;

    let driver = CassandraDriver::connect(
        CassandraConnectOptions {
            host: req.host,
            port,
            keyspace: req.keyspace,
            username: req.username,
            password,
            consistency: req.consistency,
            read_only,
            tls,
            spill_dir: Some(state.spill_dir.clone()),
            connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        },
        tunnel,
    )
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active,
    })
}

pub async fn connect_cassandra_impl(
    state: &AppState,
    req: ConnectCassandraRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_cassandra_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_sql_server_driver(
    state: &AppState,
    req: ConnectSqlServerRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());
    let port = req.port.unwrap_or(1433);
    let tls = req.tls.unwrap_or_else(|| {
        let mut cfg = TlsConfig::default();
        if cloud_iam_active {
            cfg.enabled = true;
        }
        cfg
    });

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "SQL Server")?;
    enforce_air_gap_for_ssh_opt(&effective_policy, req.ssh.as_ref())?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::SqlServer,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_pw = req.profile_id.is_some()
        && ((req.password.as_deref().is_none_or(str::is_empty)
            && req.access_token.as_deref().is_none_or(str::is_empty))
            || cloud_iam_active);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_pw) {
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::SqlServer,
                target_endpoints: endpoints,
                tls_enabled: tls.enabled,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: req.ssh.as_ref().map(|s| s.ssh_host.as_str()),
                ssh_port: req.ssh.as_ref().and_then(|s| s.ssh_port),
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let password = resolve_password_pinned(
        state,
        req.profile_id,
        req.password,
        CredentialKind::DatabasePassword,
        keychain_allowed,
    )
    .await?;
    let mut access_token = if password.is_none() {
        resolve_password_pinned(
            state,
            req.profile_id,
            req.access_token,
            CredentialKind::CloudCredential,
            keychain_allowed,
        )
        .await?
    } else {
        req.access_token
            .filter(|s| !s.is_empty())
            .map(SecretString::new)
    };
    let mut used_session_token = false;
    if let Some(handle) = req
        .azure_session_token_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let token = state.resolve_azure_session_token(handle).ok_or_else(|| {
            CairnError::auth_failed(
                "Microsoft Entra ID session token has expired or is invalid; sign in again",
            )
        })?;
        access_token = Some(token);
        used_session_token = true;
    }

    let tls_active = tls.enabled;
    let ssh_active = req.ssh.is_some();
    let tunnel = maybe_open_ssh_tunnel(
        state,
        req.profile_id,
        EngineId::SqlServer,
        &effective_policy,
        req.ssh,
        &req.host,
        port,
        &tls,
        timeout_cap,
    )
    .await?;

    let db_name = req
        .database
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| "master".to_string());
    let opts = MssqlConnectOptions {
        host: req.host.clone(),
        port,
        database: db_name.clone(),
        username: req.username.clone(),
        password,
        access_token,
        read_only,
        tls,
        tls_strict_tds8: req.tls_strict_tds8.unwrap_or(false),
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
    };

    let driver = if cloud_iam_active && !used_session_token {
        let fallback = keychain_allowed.then(|| Arc::clone(&state.credentials));
        let cred_overlay = InlineOverlayCredentialProvider::new(fallback)
            .with_secret_opt(CredentialKind::AwsAccessKeyId, req.aws_access_key_id)
            .with_secret_opt(
                CredentialKind::AwsSecretAccessKey,
                req.aws_secret_access_key,
            )
            .with_secret_opt(CredentialKind::AwsSessionToken, req.aws_session_token)
            .with_secret_opt(
                CredentialKind::GcpServiceAccountJson,
                req.gcp_service_account_json,
            )
            .with_secret_opt(CredentialKind::AzureClientSecret, req.azure_client_secret);
        let cfg = ConnectionConfig {
            profile_id,
            name: req.host.clone(),
            engine: EngineId::SqlServer,
            environment,
            read_only,
            host: Some(req.host),
            port: Some(port),
            database: Some(db_name),
            username: Some(req.username),
            file_path: None,
            tls_enabled: tls_active,
            ssh_enabled: ssh_active,
            extra_options_json: None,
            cloud_auth: effective_cloud_auth,
        };
        let runtime = CloudIamRuntimeOptions {
            air_gapped: effective_policy.air_gapped,
            token_cache: Some(Arc::clone(&state.cloud_tokens)),
            ..CloudIamRuntimeOptions::default()
        };
        let cancel = CancellationToken::new();
        MssqlDriver::connect_with_cloud_iam(opts, &cfg, &cred_overlay, &runtime, tunnel, &cancel)
            .await
            .map_err(redact_cairn_error)?
    } else {
        MssqlDriver::connect(opts, tunnel).await?
    };

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active,
    })
}

pub async fn connect_sql_server_impl(
    state: &AppState,
    req: ConnectSqlServerRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_sql_server_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

/// Exact host target triples permitted for bundled `cairn-plugin-spanner` sidecar resolution.
pub fn bundled_spanner_target_triples() -> &'static [&'static str] {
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

fn is_regular_non_symlink_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| !is_symlink_or_reparse_point(&meta) && meta.file_type().is_file())
        .unwrap_or(false)
}

fn find_tripled_sidecar_in_dir(dir: &Path) -> Option<PathBuf> {
    let exe_suffix = std::env::consts::EXE_SUFFIX;
    if let Some(triple) = option_env!("TAURI_ENV_TARGET_TRIPLE") {
        let candidate = dir.join(format!("cairn-plugin-spanner-{triple}{exe_suffix}"));
        if is_regular_non_symlink_file(&candidate) {
            return Some(candidate);
        }
    }
    for triple in bundled_spanner_target_triples() {
        let candidate = dir.join(format!("cairn-plugin-spanner-{triple}{exe_suffix}"));
        if is_regular_non_symlink_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Resolve the mandatory expected SHA-256 digest for the Spanner sidecar binary (M2 / Round-5 P1 #9).
///
/// In release builds (`allow_dev_overrides == false`), `build.rs` MUST have embedded a build-time
/// SHA-256 digest of the bundled sidecar; if it is missing, release builds fail closed instead of
/// falling back to unverified execution or an IPC-supplied digest.
pub fn resolve_expected_spanner_sha256(
    ipc_sha256: Option<String>,
    bundled_sha256: Option<&str>,
    allow_dev_overrides: bool,
) -> CairnResult<Option<String>> {
    let pinned = bundled_sha256.map(str::trim).filter(|s| !s.is_empty());
    let supplied = ipc_sha256
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if !allow_dev_overrides {
        let Some(build_digest) = pinned else {
            return Err(CairnError::policy_denied(
                "release build is missing build-pinned cairn-plugin-spanner SHA-256 digest; refusing to spawn unverified sidecar",
            ));
        };
        if let Some(ipc_digest) = supplied.as_deref() {
            if !ipc_digest.eq_ignore_ascii_case(build_digest) {
                return Err(CairnError::policy_denied(
                    "supplied sidecar SHA-256 does not match build-pinned cairn-plugin-spanner digest",
                ));
            }
        }
        return Ok(Some(build_digest.to_string()));
    }
    Ok(supplied)
}

/// Strictly resolve the `cairn-plugin-spanner` sidecar binary path.
///
/// Security boundary (M2):
/// - Matches ONLY exact bundled filenames (no wildcard `cairn-plugin-spanner-*` prefix scan).
/// - Rejects symlinks and Windows NTFS reparse points via `symlink_metadata`.
/// - When `allow_dev_overrides` is `false` (release builds), arbitrary `explicit` `binary_path`
///   values from WebView IPC are strictly rejected with `CairnError::PolicyDenied`, and only
///   the bundled sidecar sibling beside `current_exe()` is permitted.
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
        let pb = PathBuf::from(path);
        if let Ok(meta) = std::fs::symlink_metadata(&pb) {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::policy_denied(
                    "refusing to launch symlinked sidecar binary",
                ));
            }
        }
        return Ok(pb);
    }

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let plain_name = format!("cairn-plugin-spanner{exe_suffix}");

    if let Some(dir) = exe_dir {
        let direct = dir.join(&plain_name);
        if is_regular_non_symlink_file(&direct) {
            return Ok(direct);
        }

        if let Some(tripled) = find_tripled_sidecar_in_dir(dir) {
            return Ok(tripled);
        }

        if allow_dev_overrides {
            if let Some(parent) = dir.parent() {
                let parent_direct = parent.join(&plain_name);
                if is_regular_non_symlink_file(&parent_direct) {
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
            if is_regular_non_symlink_file(&staged_plain) {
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

    if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"mock://"))
    {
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

fn clamp_timeout_ms(ms: Option<u64>, override_cap: Option<Duration>) -> Option<u64> {
    clamp_timeout(ms, override_cap).map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

async fn build_spanner_driver(
    state: &AppState,
    req: ConnectSpannerSidecarRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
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

    let trusted_gcp = is_trusted_googleapis_endpoint(req.emulator_host.as_deref());
    let has_inline_token = req.access_token.as_deref().is_some_and(|s| !s.is_empty());

    // H1: Never transmit OAuth2 access tokens over plaintext http:// or to untrusted non-googleapis.com hosts.
    if has_inline_token && !trusted_gcp && !is_local_emulator {
        return Err(CairnError::policy_denied(
            "refusing to transmit Cloud Spanner OAuth2 access token to untrusted or plaintext endpoint",
        ));
    }

    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());
    let mut spanner_keychain_allowed = false;

    let mut resolved_access_token = if has_inline_token {
        req.access_token
            .filter(|s| !s.is_empty())
            .map(SecretString::new)
    } else if let Some(pid) = req.profile_id {
        if is_local_emulator {
            // Local/mock Spanner emulators never need OS Keychain GCP OAuth2 credentials.
            None
        } else if !trusted_gcp {
            return Err(CairnError::policy_denied(
                "refusing to forward OS Keychain CloudCredential to plaintext or non-googleapis.com Spanner endpoint",
            ));
        } else {
            let endpoints = match req
                .emulator_host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(eh) => extract_endpoints_strict(eh, None)?,
                None => Vec::new(),
            };
            spanner_keychain_allowed = verify_profile_pinning_for_keychain(
                state,
                &KeychainPinCheck {
                    profile_id: pid,
                    engine: EngineId::CloudSpanner,
                    target_endpoints: endpoints,
                    tls_enabled: true,
                    tls_accept_invalid_certs: false,
                    tls_ca_cert_pem: None,
                    region: None,
                    ssh_host: None,
                    ssh_port: None,
                    using_ssh_keychain: false,
                },
            )
            .await?;
            resolve_password_pinned(
                state,
                Some(pid),
                None,
                CredentialKind::CloudCredential,
                spanner_keychain_allowed,
            )
            .await?
        }
    } else {
        None
    };

    let has_inline_sa = req
        .gcp_service_account_json
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if resolved_access_token.is_none() && !is_local_emulator && (cloud_iam_active || has_inline_sa)
    {
        if !trusted_gcp {
            return Err(CairnError::policy_denied(
                "refusing to transmit GCP Cloud IAM OAuth2 token to untrusted or plaintext Spanner endpoint",
            ));
        }
        let sa_json = if let Some(inline) = req
            .gcp_service_account_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(SecretString::new(inline))
        } else if spanner_keychain_allowed {
            if let Some(pid) = req.profile_id {
                state
                    .credentials
                    .resolve_secret(pid, CredentialKind::GcpServiceAccountJson)
                    .await
                    .map_err(redact_cairn_error)?
                    .filter(|s| !s.expose().trim().is_empty())
            } else {
                None
            }
        } else {
            None
        };
        let adc = match sa_json {
            Some(sa) => parse_gcp_adc_json(sa.expose()).map_err(redact_cairn_error)?,
            None => tokio::task::spawn_blocking(|| load_gcp_adc(None))
                .await
                .map_err(|e| CairnError::internal(format!("GCP ADC worker failed: {e}")))?
                .map_err(redact_cairn_error)?,
        };
        let cancel = CancellationToken::new();
        let exchanged = exchange_gcp_oauth_token(
            &adc,
            &[GCP_CLOUD_PLATFORM_SCOPE],
            None,
            effective_policy.air_gapped,
            &cancel,
        )
        .await
        .map_err(redact_cairn_error)?;
        resolved_access_token = Some(exchanged.token);
    }

    let binary_path = resolve_spanner_sidecar_binary(req.binary_path.as_deref())?;
    let expected_sha256 = resolve_expected_spanner_sha256(
        req.expected_sha256,
        BUNDLED_SPANNER_SHA256,
        cfg!(any(debug_assertions, test)),
    )?;

    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path,
        expected_sha256,
        engine: EngineId::CloudSpanner,
        requires_external_network: !is_local_emulator,
    };

    let core_dialect = match req.dialect.as_deref() {
        Some("postgres") => SqlDialect::Postgres,
        _ => SqlDialect::SpannerGoogleSql,
    };

    let tls_active = !is_local_emulator
        || req
            .emulator_host
            .as_deref()
            .is_some_and(|u| u.trim().to_ascii_lowercase().starts_with("https://"));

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
    if let Some(cap_ms) = clamp_timeout_ms(None, timeout_cap) {
        if let Some(obj) = connect_params.as_object_mut() {
            obj.insert(
                "connectTimeoutMs".to_string(),
                serde_json::Value::Number(cap_ms.into()),
            );
        }
    }
    if let Some(token) = resolved_access_token.as_ref() {
        let token_copy = Zeroizing::new(token.expose().to_string());
        if let Some(obj) = connect_params.as_object_mut() {
            obj.insert(
                "accessToken".to_string(),
                serde_json::Value::String((*token_copy).clone()),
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

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active: false,
    })
}

pub async fn connect_spanner_sidecar_impl(
    state: &AppState,
    req: ConnectSpannerSidecarRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_spanner_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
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

pub async fn get_table_info_impl(
    state: &AppState,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
) -> CairnResult<TableInfoSummary> {
    let (ns_opt, resolved_table) = split_qualified_table_name(namespace.as_deref(), &table);
    if resolved_table.is_empty() {
        return Err(CairnError::invalid_input("table name must not be empty"));
    }
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);

    match rel
        .get_table_info(&ctx, ns_opt.as_deref(), &resolved_table)
        .await
    {
        Ok(summary) => Ok(summary),
        Err(CairnError::Unsupported(_)) => {
            let ddl = rel
                .get_table_ddl(&ctx, ns_opt.as_deref(), &resolved_table)
                .await
                .ok();
            let mut table_type = "TABLE".to_string();
            let mut resolved_ns = ns_opt.clone();
            let mut parent_table = None;
            if let Ok(schema) = rel.introspect_schema(&ctx).await {
                let target_lower = resolved_table.to_ascii_lowercase();
                for ns in &schema.namespaces {
                    let ns_matches = ns_opt
                        .as_deref()
                        .is_none_or(|want| ns.name.eq_ignore_ascii_case(want));
                    if !ns_matches {
                        continue;
                    }
                    if let Some(t) = ns
                        .tables
                        .iter()
                        .find(|t| t.name.to_ascii_lowercase() == target_lower)
                    {
                        table_type = t.kind.clone();
                        resolved_ns = Some(ns.name.clone());
                        parent_table = t.parent_table.clone();
                        break;
                    }
                }
            }
            Ok(TableInfoSummary {
                table_name: resolved_table,
                namespace: resolved_ns,
                table_type,
                exact_row_count: None,
                data_size_bytes: None,
                index_size_bytes: None,
                total_size_bytes: None,
                engine_name: Some(format!("{:?}", driver.engine_id())),
                collation: None,
                comment: None,
                parent_table,
                ddl,
            })
        }
        Err(err) => Err(err),
    }
}

pub fn get_statement_at_cursor_impl(
    sql: &str,
    byte_offset: usize,
    dialect: Option<&str>,
) -> Option<StatementAtCursorResponse> {
    let resolved = resolve_sql_dialect(dialect);
    let (statement_index, stmt) = statement_at_cursor(sql, byte_offset, resolved)?;
    Some(StatementAtCursorResponse {
        sql: stmt.raw_slice,
        start_byte: stmt.start_byte,
        end_byte: stmt.end_byte,
        statement_index,
    })
}

/// Pure read-only DDL SQL preview generator (NEVER executes SQL; execution MUST route through
/// `execute_sql` so `PreExecutionPolicy`, Read-Only, Production confirmation, and `AuditSink` apply).
pub fn build_ddl_sql_impl(
    action: &DdlAction,
    dialect: Option<&str>,
) -> CairnResult<BuildDdlSqlResponse> {
    let resolved = resolve_sql_dialect(dialect);
    let sql = cairn_core::build_ddl_sql(action, resolved)?;
    Ok(BuildDdlSqlResponse { sql })
}

/// Pure read-only table schema comparison and migration SQL preview generator (NEVER executes SQL).
pub fn diff_table_schemas_impl(
    source_table: &TableMeta,
    target_table: &TableMeta,
    dialect: Option<&str>,
) -> CairnResult<SchemaDiffResult> {
    let resolved = resolve_sql_dialect(dialect);
    cairn_core::diff_table_schemas(source_table, target_table, resolved)
}

/// Request payload for full-schema comparison and migration DDL preview (`diff_schemas_ipc`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSchemasIpcRequest {
    #[serde(default)]
    pub source_connection_id: Option<Uuid>,
    #[serde(default)]
    pub target_connection_id: Option<Uuid>,
    #[serde(default)]
    pub source_snapshot: Option<SchemaSnapshot>,
    #[serde(default)]
    pub target_snapshot: Option<SchemaSnapshot>,
    #[serde(default)]
    pub dialect: Option<String>,
    #[serde(default)]
    pub include_destructive: Option<bool>,
}

/// Pure read-only full-schema diff and migration DDL preview across two active connections
/// and/or explicit `SchemaSnapshot` payloads (NEVER executes DDL).
pub async fn diff_schemas_ipc_impl(
    state: &AppState,
    request: DiffSchemasIpcRequest,
) -> CairnResult<SchemaDiffReport> {
    let (source_snapshot, source_dialect) =
        match (request.source_snapshot, request.source_connection_id) {
            (Some(snap), conn_opt) => {
                let dialect = if let Some(cid) = conn_opt {
                    lookup_connection(state, cid)
                        .await
                        .ok()
                        .and_then(|(drv, _, _, _)| drv.relational().map(|r| r.dialect()))
                } else {
                    None
                };
                (snap, dialect)
            }
            (None, Some(cid)) => resolve_connection_schema_and_dialect(state, cid)
                .await
                .map_err(redact_cairn_error)?,
            (None, None) => {
                return Err(CairnError::invalid_input(
                    "either sourceConnectionId or sourceSnapshot must be provided",
                ));
            }
        };

    let (target_snapshot, target_dialect) =
        match (request.target_snapshot, request.target_connection_id) {
            (Some(snap), conn_opt) => {
                let dialect = if let Some(cid) = conn_opt {
                    lookup_connection(state, cid)
                        .await
                        .ok()
                        .and_then(|(drv, _, _, _)| drv.relational().map(|r| r.dialect()))
                } else {
                    None
                };
                (snap, dialect)
            }
            (None, Some(cid)) => resolve_connection_schema_and_dialect(state, cid)
                .await
                .map_err(redact_cairn_error)?,
            (None, None) => {
                return Err(CairnError::invalid_input(
                    "either targetConnectionId or targetSnapshot must be provided",
                ));
            }
        };

    let resolved_dialect = match request
        .dialect
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => resolve_sql_dialect(Some(raw)),
        None => target_dialect
            .or(source_dialect)
            .unwrap_or(SqlDialect::Ansi),
    };

    let options = SchemaDiffOptions {
        include_destructive: request.include_destructive.unwrap_or(false),
    };

    Ok(diff_schemas(
        &source_snapshot,
        &target_snapshot,
        resolved_dialect,
        &options,
    ))
}

async fn resolve_connection_schema_and_dialect(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<(SchemaSnapshot, Option<SqlDialect>)> {
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let dialect = rel.dialect();
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let schema = rel.introspect_schema(&ctx).await?;
    let schema_for_cache = schema.clone();
    let _ = run_store_blocking(state.store.clone(), move |store| {
        store
            .schema_cache()
            .put(profile_id, &schema_for_cache, DEFAULT_SCHEMA_CACHE_TTL_SECS)
    })
    .await;
    Ok((schema, Some(dialect)))
}

/// Hard validation & safety bounds for `search_database_fulltext`.
pub const MAX_SEARCH_QUERY_CHARS: usize = 256;
pub const DEFAULT_SEARCH_MAX_TABLES: u32 = 25;
pub const MAX_SEARCH_TABLES: u32 = 100;
pub const DEFAULT_SEARCH_MAX_MATCHES_PER_TABLE: u32 = 10;
pub const MAX_SEARCH_MATCHES_PER_TABLE: u32 = 50;
pub const DEFAULT_SEARCH_MAX_TOTAL_MATCHES: u32 = 200;
pub const MAX_SEARCH_TOTAL_MATCHES: u32 = 500;
const MAX_SEARCH_COLUMNS_PER_TABLE: usize = 64;
const MAX_SEARCH_PREVIEW_CHARS: usize = 220;

/// Scope selector for `search_database_fulltext`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseSearchScope {
    #[default]
    All,
    Objects,
    Data,
}

/// Classification of a single full-text database search result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseSearchMatchKind {
    Object,
    Data,
}

/// Request payload for `search_database_fulltext`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSearchRequest {
    pub connection_id: Uuid,
    pub query: String,
    #[serde(default)]
    pub scope: Option<DatabaseSearchScope>,
    #[serde(default)]
    pub max_tables: Option<u32>,
    #[serde(default)]
    pub max_matches_per_table: Option<u32>,
    #[serde(default)]
    pub max_total_matches: Option<u32>,
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    #[serde(default)]
    pub request_id: Option<Uuid>,
}

/// Structured match returned by `search_database_fulltext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSearchMatch {
    pub kind: DatabaseSearchMatchKind,
    pub schema: String,
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_type: Option<String>,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_key_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_key_value: Option<String>,
    pub matched_text: String,
}

/// Response payload returned by `search_database_fulltext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSearchResponse {
    pub query: String,
    pub scope: DatabaseSearchScope,
    pub matches: Vec<DatabaseSearchMatch>,
    pub tables_scanned: usize,
    pub truncated: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// Read-only full-text search across database schema objects and bounded table row data.
///
/// Security invariants:
/// - Validates query non-empty (max 256 chars, zero NUL bytes) and strictly clamps table/match caps.
/// - Works cleanly in Read-Only mode (executes strictly read-only introspection & bounded `SELECT`).
/// - Quotes all SQL identifiers via dialect-aware quoting and escapes both single quotes and
///   `LIKE` wildcards (`%`, `_`, `\`) so untrusted queries can never cause SQL injection.
/// - Respects `CancellationToken` across introspection, DDL lookups, and per-table scans.
/// - Scrubs all error strings and per-table warnings through `Redactor::redact`.
pub async fn search_database_fulltext_impl(
    state: &AppState,
    request: DatabaseSearchRequest,
) -> CairnResult<DatabaseSearchResponse> {
    let started = Instant::now();
    let trimmed_query = request.query.trim();
    if trimmed_query.is_empty() {
        return Err(CairnError::invalid_input("search query must not be empty"));
    }
    if trimmed_query.contains('\0') {
        return Err(CairnError::invalid_input(
            "search query must not contain NUL characters",
        ));
    }
    if trimmed_query.chars().count() > MAX_SEARCH_QUERY_CHARS {
        return Err(CairnError::invalid_input(format!(
            "search query must not exceed {MAX_SEARCH_QUERY_CHARS} characters"
        )));
    }

    let scope = request.scope.unwrap_or_default();
    let max_tables = request
        .max_tables
        .unwrap_or(DEFAULT_SEARCH_MAX_TABLES)
        .clamp(1, MAX_SEARCH_TABLES) as usize;
    let max_matches_per_table = request
        .max_matches_per_table
        .unwrap_or(DEFAULT_SEARCH_MAX_MATCHES_PER_TABLE)
        .clamp(1, MAX_SEARCH_MATCHES_PER_TABLE) as usize;
    let max_total_matches = request
        .max_total_matches
        .unwrap_or(DEFAULT_SEARCH_MAX_TOTAL_MATCHES)
        .clamp(1, MAX_SEARCH_TOTAL_MATCHES) as usize;
    let case_sensitive = request.case_sensitive.unwrap_or(false);

    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, request.connection_id)
            .await
            .map_err(redact_cairn_error)?;
    let rel = driver.relational().ok_or_else(|| {
        CairnError::unsupported("fulltext database search requires a relational SQL connection")
    })?;
    let dialect = rel.dialect();

    let req_id = request.request_id.unwrap_or_else(Uuid::new_v4);
    let cancel = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_cancellation_token(cancel.clone());
    ctx.request_id = req_id;
    state
        .register_cancel(req_id, request.connection_id, cancel.clone())
        .await;
    state
        .register_tracked_operation(
            req_id,
            request.connection_id,
            "searching",
            &format!("SEARCH_DATABASE scope={scope:?}"),
        )
        .await;

    let search_res: CairnResult<DatabaseSearchResponse> = async {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let schema = rel.introspect_schema(&ctx).await?;
        let needle_lower = trimmed_query.to_lowercase();

        let mut matches: Vec<DatabaseSearchMatch> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut tables_scanned: usize = 0;
        let mut truncated = false;

        // 1. Object metadata & view/DDL search.
        if matches!(
            scope,
            DatabaseSearchScope::All | DatabaseSearchScope::Objects
        ) {
            let mut ddl_inspected: usize = 0;

            'obj_loop: for ns in &schema.namespaces {
                if is_system_search_namespace(&ns.name) {
                    continue;
                }
                for table in &ns.tables {
                    if cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if is_internal_sqlite_table(&table.name) {
                        continue;
                    }
                    if matches.len() >= max_total_matches {
                        truncated = true;
                        break 'obj_loop;
                    }

                    let is_view = table.kind.to_ascii_uppercase().contains("VIEW");
                    let mut table_matched_meta = false;

                    if search_text_matches(
                        &table.name,
                        trimmed_query,
                        &needle_lower,
                        case_sensitive,
                    ) {
                        table_matched_meta = true;
                        matches.push(DatabaseSearchMatch {
                            kind: DatabaseSearchMatchKind::Object,
                            schema: ns.name.clone(),
                            table: table.name.clone(),
                            column: None,
                            object_type: Some(if is_view { "view" } else { "table" }.to_string()),
                            preview: format!(
                                "{} {}.{} ({} columns)",
                                table.kind,
                                ns.name,
                                table.name,
                                table.columns.len()
                            ),
                            row_key_column: None,
                            row_key_value: None,
                            matched_text: table.name.clone(),
                        });
                        if matches.len() >= max_total_matches {
                            truncated = true;
                            break 'obj_loop;
                        }
                    }

                    for col in &table.columns {
                        if matches.len() >= max_total_matches {
                            truncated = true;
                            break 'obj_loop;
                        }
                        if search_text_matches(
                            &col.name,
                            trimmed_query,
                            &needle_lower,
                            case_sensitive,
                        ) {
                            table_matched_meta = true;
                            matches.push(DatabaseSearchMatch {
                                kind: DatabaseSearchMatchKind::Object,
                                schema: ns.name.clone(),
                                table: table.name.clone(),
                                column: Some(col.name.clone()),
                                object_type: Some("column".to_string()),
                                preview: format!(
                                    "{}.{} ({}{})",
                                    table.name,
                                    col.name,
                                    col.data_type,
                                    if col.is_primary_key { ", PK" } else { "" }
                                ),
                                row_key_column: None,
                                row_key_value: None,
                                matched_text: col.name.clone(),
                            });
                        } else if search_text_matches(
                            &col.data_type,
                            trimmed_query,
                            &needle_lower,
                            case_sensitive,
                        ) {
                            table_matched_meta = true;
                            matches.push(DatabaseSearchMatch {
                                kind: DatabaseSearchMatchKind::Object,
                                schema: ns.name.clone(),
                                table: table.name.clone(),
                                column: Some(col.name.clone()),
                                object_type: Some("column_type".to_string()),
                                preview: format!("{}.{} : {}", table.name, col.name, col.data_type),
                                row_key_column: None,
                                row_key_value: None,
                                matched_text: col.data_type.clone(),
                            });
                        }
                    }

                    for idx in &table.indexes {
                        if matches.len() >= max_total_matches {
                            truncated = true;
                            break 'obj_loop;
                        }
                        if search_text_matches(
                            &idx.name,
                            trimmed_query,
                            &needle_lower,
                            case_sensitive,
                        ) {
                            table_matched_meta = true;
                            matches.push(DatabaseSearchMatch {
                                kind: DatabaseSearchMatchKind::Object,
                                schema: ns.name.clone(),
                                table: table.name.clone(),
                                column: idx.columns.first().cloned(),
                                object_type: Some("index".to_string()),
                                preview: format!(
                                    "{}INDEX {} ON {} ({})",
                                    if idx.unique { "UNIQUE " } else { "" },
                                    idx.name,
                                    table.name,
                                    idx.columns.join(", ")
                                ),
                                row_key_column: None,
                                row_key_value: None,
                                matched_text: idx.name.clone(),
                            });
                        }
                    }

                    for fk in &table.foreign_keys {
                        if matches.len() >= max_total_matches {
                            truncated = true;
                            break 'obj_loop;
                        }
                        let fk_name_hit = search_text_matches(
                            &fk.name,
                            trimmed_query,
                            &needle_lower,
                            case_sensitive,
                        );
                        let fk_ref_hit = search_text_matches(
                            &fk.referenced_table,
                            trimmed_query,
                            &needle_lower,
                            case_sensitive,
                        );
                        if fk_name_hit || fk_ref_hit {
                            table_matched_meta = true;
                            matches.push(DatabaseSearchMatch {
                                kind: DatabaseSearchMatchKind::Object,
                                schema: ns.name.clone(),
                                table: table.name.clone(),
                                column: fk.columns.first().cloned(),
                                object_type: Some("foreign_key".to_string()),
                                preview: format!(
                                    "FK {} ({}) -> {}({})",
                                    fk.name,
                                    fk.columns.join(", "),
                                    fk.referenced_table,
                                    fk.referenced_columns.join(", ")
                                ),
                                row_key_column: None,
                                row_key_value: None,
                                matched_text: if fk_name_hit {
                                    fk.name.clone()
                                } else {
                                    fk.referenced_table.clone()
                                },
                            });
                        }
                    }

                    // Inspect view DDL always (up to max_tables) and table DDL when no metadata hit yet.
                    if (is_view || !table_matched_meta) && ddl_inspected < max_tables {
                        ddl_inspected = ddl_inspected.saturating_add(1);
                        let ns_arg = if ns.name.trim().is_empty() {
                            None
                        } else {
                            Some(ns.name.as_str())
                        };
                        if let Ok(ddl) = rel.get_table_ddl(&ctx, ns_arg, &table.name).await {
                            if search_text_matches(
                                &ddl,
                                trimmed_query,
                                &needle_lower,
                                case_sensitive,
                            ) {
                                if matches.len() >= max_total_matches {
                                    truncated = true;
                                    break 'obj_loop;
                                }
                                let snippet =
                                    extract_match_snippet(&ddl, trimmed_query, case_sensitive);
                                matches.push(DatabaseSearchMatch {
                                    kind: DatabaseSearchMatchKind::Object,
                                    schema: ns.name.clone(),
                                    table: table.name.clone(),
                                    column: None,
                                    object_type: Some(
                                        if is_view { "view_ddl" } else { "ddl" }.to_string(),
                                    ),
                                    preview: snippet.clone(),
                                    row_key_column: None,
                                    row_key_value: None,
                                    matched_text: snippet,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 2. Bounded read-only table row data search.
        if matches!(scope, DatabaseSearchScope::All | DatabaseSearchScope::Data) {
            'data_loop: for ns in &schema.namespaces {
                if is_system_search_namespace(&ns.name) {
                    continue;
                }
                for table in &ns.tables {
                    if cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    if table.kind.to_ascii_uppercase().contains("VIEW")
                        || is_internal_sqlite_table(&table.name)
                    {
                        continue;
                    }
                    if matches.len() >= max_total_matches {
                        truncated = true;
                        break 'data_loop;
                    }
                    if tables_scanned >= max_tables {
                        truncated = true;
                        break 'data_loop;
                    }

                    let searchable_cols: Vec<String> = table
                        .columns
                        .iter()
                        .filter(|c| !is_binary_column_type(&c.data_type))
                        .take(MAX_SEARCH_COLUMNS_PER_TABLE)
                        .map(|c| c.name.clone())
                        .collect();
                    if searchable_cols.is_empty() {
                        continue;
                    }

                    let row_key_col: Option<String> = table
                        .columns
                        .iter()
                        .find(|c| c.is_primary_key)
                        .or_else(|| table.columns.first())
                        .map(|c| c.name.clone());

                    let mut select_cols: Vec<String> =
                        Vec::with_capacity(searchable_cols.len() + 1);
                    let mut seen_cols: HashSet<String> = HashSet::new();
                    if let Some(ref pk) = row_key_col {
                        if seen_cols.insert(pk.to_ascii_lowercase()) {
                            select_cols.push(pk.clone());
                        }
                    }
                    for col_name in &searchable_cols {
                        if seen_cols.insert(col_name.to_ascii_lowercase()) {
                            select_cols.push(col_name.clone());
                        }
                    }

                    let select_sql = build_fulltext_select_sql(
                        dialect,
                        &ns.name,
                        &table.name,
                        &select_cols,
                        &searchable_cols,
                        trimmed_query,
                        case_sensitive,
                        max_matches_per_table,
                    );

                    tables_scanned = tables_scanned.saturating_add(1);

                    match rel.execute_query(&ctx, &select_sql).await {
                        Ok(RelationalExecutionOutcome::ResultSet { handle, .. }) => {
                            let cancel_bg = cancel.clone();
                            let row_limit = max_matches_per_table;
                            let rows = tokio::task::spawn_blocking(move || {
                                handle.read_rows_as_text(row_limit, &cancel_bg)
                            })
                            .await
                            .map_err(|e| {
                                CairnError::internal(format!("fulltext scan reader failed: {e}"))
                            })??;

                            let key_col_idx = row_key_col.as_ref().and_then(|pk| {
                                select_cols.iter().position(|c| c.eq_ignore_ascii_case(pk))
                            });
                            let searchable_set: HashSet<String> = searchable_cols
                                .iter()
                                .map(|c| c.to_ascii_lowercase())
                                .collect();

                            let mut table_matches = 0usize;
                            for row in &rows {
                                if table_matches >= max_matches_per_table {
                                    break;
                                }
                                if matches.len() >= max_total_matches {
                                    truncated = true;
                                    break 'data_loop;
                                }

                                let key_val = key_col_idx
                                    .and_then(|idx| row.get(idx))
                                    .and_then(|v| v.clone());
                                let row_preview = format_row_preview(&select_cols, row);

                                for (col_idx, col_name) in select_cols.iter().enumerate() {
                                    if table_matches >= max_matches_per_table {
                                        break;
                                    }
                                    if matches.len() >= max_total_matches {
                                        truncated = true;
                                        break 'data_loop;
                                    }
                                    if !searchable_set.contains(&col_name.to_ascii_lowercase()) {
                                        continue;
                                    }
                                    let Some(cell_val) =
                                        row.get(col_idx).and_then(|v| v.as_deref())
                                    else {
                                        continue;
                                    };
                                    if search_text_matches(
                                        cell_val,
                                        trimmed_query,
                                        &needle_lower,
                                        case_sensitive,
                                    ) {
                                        let matched_snippet = extract_match_snippet(
                                            cell_val,
                                            trimmed_query,
                                            case_sensitive,
                                        );
                                        matches.push(DatabaseSearchMatch {
                                            kind: DatabaseSearchMatchKind::Data,
                                            schema: ns.name.clone(),
                                            table: table.name.clone(),
                                            column: Some(col_name.clone()),
                                            object_type: None,
                                            preview: row_preview.clone(),
                                            row_key_column: row_key_col.clone(),
                                            row_key_value: key_val.clone(),
                                            matched_text: matched_snippet,
                                        });
                                        table_matches = table_matches.saturating_add(1);
                                    }
                                }
                            }
                        }
                        Ok(RelationalExecutionOutcome::Affected { .. }) => {}
                        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
                        Err(err) => {
                            let redacted = Redactor::redact(&err.to_string());
                            warnings.push(format!(
                                "Skipped table `{}.{}`: {redacted}",
                                ns.name, table.name
                            ));
                        }
                    }
                }
            }
        }

        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DatabaseSearchResponse {
            query: trimmed_query.to_string(),
            scope,
            matches,
            tables_scanned,
            truncated,
            elapsed_ms,
            warnings,
        })
    }
    .await;

    state.remove_cancel(req_id).await;
    search_res.map_err(redact_cairn_error)
}

fn is_system_search_namespace(ns: &str) -> bool {
    let lower = ns.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "information_schema" | "pg_catalog" | "pg_toast" | "performance_schema" | "sys"
    )
}

fn is_internal_sqlite_table(table: &str) -> bool {
    table.to_ascii_lowercase().starts_with("sqlite_")
}

fn is_binary_column_type(data_type: &str) -> bool {
    let upper = data_type.trim().to_ascii_uppercase();
    let base = upper.split('(').next().unwrap_or(&upper).trim();
    matches!(
        base,
        "BLOB"
            | "BYTEA"
            | "BINARY"
            | "VARBINARY"
            | "IMAGE"
            | "TINYBLOB"
            | "MEDIUMBLOB"
            | "LONGBLOB"
            | "RAW"
            | "LONG RAW"
            | "BFILE"
    )
}

fn search_text_matches(
    haystack: &str,
    needle: &str,
    needle_lower: &str,
    case_sensitive: bool,
) -> bool {
    if case_sensitive {
        haystack.contains(needle)
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            other => out.push(other),
        }
    }
    out
}

fn quote_search_segment(ident: &str, dialect: SqlDialect) -> String {
    let cleaned: String = ident
        .chars()
        .filter(|c| *c != '\0' && *c != '\r' && *c != '\n')
        .collect();
    if cleaned.contains('.') {
        match dialect {
            SqlDialect::Mysql
            | SqlDialect::SpannerGoogleSql
            | SqlDialect::ClickHouse
            | SqlDialect::BigQuery => format!("`{}`", cleaned.replace('`', "``")),
            SqlDialect::TSql => format!("[{}]", cleaned.replace(']', "]]")),
            _ => format!("\"{}\"", cleaned.replace('"', "\"\"")),
        }
    } else {
        quote_sql_identifier(&cleaned, dialect)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_fulltext_select_sql(
    dialect: SqlDialect,
    ns: &str,
    table_name: &str,
    select_cols: &[String],
    searchable_cols: &[String],
    query: &str,
    case_sensitive: bool,
    limit: usize,
) -> String {
    let trimmed_ns = ns.trim();
    let q_table = if trimmed_ns.is_empty()
        || (dialect == SqlDialect::Sqlite && trimmed_ns.eq_ignore_ascii_case("main"))
    {
        quote_search_segment(table_name, dialect)
    } else {
        format!(
            "{}.{}",
            quote_search_segment(trimmed_ns, dialect),
            quote_search_segment(table_name, dialect)
        )
    };

    let q_select_cols = select_cols
        .iter()
        .map(|c| quote_search_segment(c, dialect))
        .collect::<Vec<_>>()
        .join(", ");

    let escaped_like = escape_like_pattern(query);
    let like_pattern = format!("%{escaped_like}%");
    let like_lit = format_sql_literal(Some(&like_pattern), dialect);
    let raw_lit = format_sql_literal(Some(query), dialect);
    let esc_lit = format_sql_literal(Some("\\"), dialect);

    let predicates: Vec<String> = searchable_cols
        .iter()
        .map(|col| {
            let q_col = quote_search_segment(col, dialect);
            match dialect {
                SqlDialect::Sqlite => {
                    if case_sensitive {
                        format!("INSTR(CAST({q_col} AS TEXT), {raw_lit}) > 0")
                    } else {
                        format!(
                            "LOWER(CAST({q_col} AS TEXT)) LIKE LOWER({like_lit}) ESCAPE {esc_lit}"
                        )
                    }
                }
                SqlDialect::Postgres | SqlDialect::DuckDb => {
                    if case_sensitive {
                        format!("CAST({q_col} AS TEXT) LIKE {like_lit} ESCAPE {esc_lit}")
                    } else {
                        format!("CAST({q_col} AS TEXT) ILIKE {like_lit} ESCAPE {esc_lit}")
                    }
                }
                SqlDialect::Mysql => {
                    if case_sensitive {
                        format!("CAST({q_col} AS CHAR) LIKE BINARY {like_lit} ESCAPE {esc_lit}")
                    } else {
                        format!(
                            "LOWER(CAST({q_col} AS CHAR)) LIKE LOWER({like_lit}) ESCAPE {esc_lit}"
                        )
                    }
                }
                SqlDialect::TSql => {
                    if case_sensitive {
                        format!(
                            "CAST({q_col} AS NVARCHAR(MAX)) LIKE {like_lit} ESCAPE {esc_lit}"
                        )
                    } else {
                        format!(
                            "LOWER(CAST({q_col} AS NVARCHAR(MAX))) LIKE LOWER({like_lit}) ESCAPE {esc_lit}"
                        )
                    }
                }
                SqlDialect::Oracle => {
                    if case_sensitive {
                        format!("TO_CHAR({q_col}) LIKE {like_lit} ESCAPE {esc_lit}")
                    } else {
                        format!("LOWER(TO_CHAR({q_col})) LIKE LOWER({like_lit}) ESCAPE {esc_lit}")
                    }
                }
                SqlDialect::Snowflake => {
                    if case_sensitive {
                        format!("TO_VARCHAR({q_col}) LIKE {like_lit} ESCAPE {esc_lit}")
                    } else {
                        format!(
                            "LOWER(TO_VARCHAR({q_col})) LIKE LOWER({like_lit}) ESCAPE {esc_lit}"
                        )
                    }
                }
                SqlDialect::ClickHouse => {
                    if case_sensitive {
                        format!("position(toString({q_col}), {raw_lit}) > 0")
                    } else {
                        format!("positionCaseInsensitive(toString({q_col}), {raw_lit}) > 0")
                    }
                }
                SqlDialect::BigQuery | SqlDialect::SpannerGoogleSql => {
                    if case_sensitive {
                        format!("STRPOS(CAST({q_col} AS STRING), {raw_lit}) > 0")
                    } else {
                        format!("STRPOS(LOWER(CAST({q_col} AS STRING)), LOWER({raw_lit})) > 0")
                    }
                }
                SqlDialect::Ansi | SqlDialect::Athena | SqlDialect::Cql => {
                    if case_sensitive {
                        format!("CAST({q_col} AS VARCHAR) LIKE {like_lit} ESCAPE {esc_lit}")
                    } else {
                        format!(
                            "LOWER(CAST({q_col} AS VARCHAR)) LIKE LOWER({like_lit}) ESCAPE {esc_lit}"
                        )
                    }
                }
            }
        })
        .collect();

    let where_clause = predicates.join(" OR ");
    match dialect {
        SqlDialect::TSql => {
            format!("SELECT TOP {limit} {q_select_cols} FROM {q_table} WHERE ({where_clause})")
        }
        SqlDialect::Oracle => {
            format!(
                "SELECT {q_select_cols} FROM {q_table} WHERE ({where_clause}) FETCH FIRST {limit} ROWS ONLY"
            )
        }
        _ => {
            format!("SELECT {q_select_cols} FROM {q_table} WHERE ({where_clause}) LIMIT {limit}")
        }
    }
}

fn format_row_preview(columns: &[String], row: &[Option<String>]) -> String {
    let mut parts = Vec::new();
    for (idx, col) in columns.iter().enumerate() {
        let val = row.get(idx).and_then(|v| v.as_deref()).unwrap_or("NULL");
        let compact = val.split_whitespace().collect::<Vec<_>>().join(" ");
        parts.push(format!("{col}={compact}"));
    }
    truncate_chars(&parts.join(", "), MAX_SEARCH_PREVIEW_CHARS)
}

fn find_case_insensitive_char_index(haystack: &str, needle: &str) -> Option<usize> {
    let needle_lower = needle.to_lowercase();
    if needle_lower.is_empty() {
        return Some(0);
    }
    let mut lower = String::with_capacity(haystack.len());
    let mut char_byte_starts: Vec<usize> = Vec::with_capacity(haystack.len());
    for ch in haystack.chars() {
        char_byte_starts.push(lower.len());
        for lc in ch.to_lowercase() {
            lower.push(lc);
        }
    }
    let found_byte = lower.find(&needle_lower)?;
    let idx = char_byte_starts.partition_point(|&b| b <= found_byte);
    Some(idx.saturating_sub(1))
}

fn extract_match_snippet(text: &str, needle: &str, case_sensitive: bool) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= MAX_SEARCH_PREVIEW_CHARS {
        return compact;
    }
    let match_char_idx = if case_sensitive {
        compact.find(needle).map(|b| compact[..b].chars().count())
    } else {
        find_case_insensitive_char_index(&compact, needle)
    };
    let Some(pos) = match_char_idx else {
        return truncate_chars(&compact, MAX_SEARCH_PREVIEW_CHARS);
    };
    let chars: Vec<char> = compact.chars().collect();
    let start = pos.min(chars.len()).saturating_sub(60);
    let end = start
        .saturating_add(MAX_SEARCH_PREVIEW_CHARS)
        .min(chars.len());
    let mut snippet: String = chars[start..end].iter().collect();
    if start > 0 {
        snippet.insert_str(0, "...");
    }
    if end < chars.len() {
        snippet.push_str("...");
    }
    snippet
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// Hard per-object-kind row limit for `list_db_objects_ipc`.
pub const MAX_DB_OBJECTS_PER_KIND: usize = 200;
const MAX_DB_OBJECT_SCHEMA_CHARS: usize = 256;
const MAX_DB_OBJECT_DEFINITION_CHARS: usize = 65_536;

/// Hard live-session row cap for `list_active_sessions_ipc`.
pub const MAX_ACTIVE_SESSIONS: usize = 200;
const MAX_SESSION_QUERY_PREVIEW_CHARS: usize = 500;

/// Non-table database object classification for `list_db_objects_ipc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbObjectKind {
    View,
    Function,
    Procedure,
    Trigger,
    Sequence,
}

/// Request payload for `list_db_objects_ipc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDbObjectsRequest {
    pub connection_id: Uuid,
    #[serde(default)]
    pub schema: Option<String>,
}

/// Single non-table database object summary returned by `list_db_objects_ipc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbObjectSummary {
    pub kind: DbObjectKind,
    pub schema: String,
    pub name: String,
    #[serde(default)]
    pub definition: Option<String>,
    #[serde(default)]
    pub return_type: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub table_name: Option<String>,
}

/// Categorized non-table database objects returned by `list_db_objects_ipc`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDbObjectsResponse {
    pub views: Vec<DbObjectSummary>,
    pub routines: Vec<DbObjectSummary>,
    pub triggers: Vec<DbObjectSummary>,
    pub sequences: Vec<DbObjectSummary>,
    pub warnings: Vec<String>,
}

async fn run_internal_readonly_rows(
    rel: &dyn cairn_core::RelationalDriver,
    ctx: &ExecutionContext,
    sql: &str,
    limit: usize,
) -> CairnResult<Vec<Vec<Option<String>>>> {
    match rel.execute_query(ctx, sql).await? {
        RelationalExecutionOutcome::ResultSet { handle, .. } => {
            let cancel_bg = ctx.cancel.clone();
            tokio::task::spawn_blocking(move || handle.read_rows_as_text(limit, &cancel_bg))
                .await
                .map_err(|e| CairnError::internal(format!("internal query reader failed: {e}")))?
        }
        RelationalExecutionOutcome::Affected { .. } => Ok(Vec::new()),
    }
}

fn clean_opt_cell(row: &[Option<String>], idx: usize) -> Option<String> {
    row.get(idx)
        .and_then(|v| v.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn clean_definition_cell(row: &[Option<String>], idx: usize) -> Option<String> {
    let raw = row.get(idx).and_then(|v| v.as_deref())?.trim();
    if raw.is_empty() {
        return None;
    }
    let redacted = Redactor::redact(raw);
    Some(truncate_chars(&redacted, MAX_DB_OBJECT_DEFINITION_CHARS))
}

fn parse_routine_kind(raw: Option<&str>) -> DbObjectKind {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("procedure" | "p") => DbObjectKind::Procedure,
        _ => DbObjectKind::Function,
    }
}

fn build_schema_predicate(
    column: &str,
    schema_filter: Option<&str>,
    dialect: SqlDialect,
    system_schemas: &[&str],
) -> String {
    if let Some(s) = schema_filter {
        let lit = format_sql_literal(Some(s), dialect);
        format!("{column} = {lit}")
    } else if system_schemas.is_empty() {
        "1 = 1".to_string()
    } else {
        let quoted: Vec<String> = system_schemas
            .iter()
            .map(|sys| format_sql_literal(Some(sys), dialect))
            .collect();
        format!("{column} NOT IN ({})", quoted.join(", "))
    }
}

/// Read-only inspection of non-table database objects (views, routines, triggers, sequences)
/// strictly bounded to `MAX_DB_OBJECTS_PER_KIND` (200) per category.
pub async fn list_db_objects_ipc_impl(
    state: &AppState,
    request: ListDbObjectsRequest,
) -> CairnResult<ListDbObjectsResponse> {
    let schema_filter: Option<String> = match request.schema.as_deref() {
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err(CairnError::invalid_input(
                    "schema filter must not contain control characters",
                ));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > MAX_DB_OBJECT_SCHEMA_CHARS {
                return Err(CairnError::invalid_input(format!(
                    "schema filter must not exceed {MAX_DB_OBJECT_SCHEMA_CHARS} characters"
                )));
            } else {
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    let (driver, profile_id, environment, _conn_read_only) =
        lookup_connection(state, request.connection_id)
            .await
            .map_err(redact_cairn_error)?;
    let rel = driver.relational().ok_or_else(|| {
        CairnError::unsupported("database object inspection requires a relational SQL connection")
    })?;
    let engine = driver.engine_id();
    let dialect = rel.dialect();
    // Always execute strictly in read-only execution context so it works cleanly in Read-Only mode.
    let ctx = ExecutionContext::new(profile_id, environment, true);
    let schema_ref = schema_filter.as_deref();

    let mut resp = ListDbObjectsResponse::default();
    let limit = MAX_DB_OBJECTS_PER_KIND;

    match engine {
        EngineId::Sqlite | EngineId::Libsql => {
            let (catalog, schema_name) = match schema_ref {
                None => ("sqlite_master", "main"),
                Some(s) if s.eq_ignore_ascii_case("main") => ("sqlite_master", "main"),
                Some(s) if s.eq_ignore_ascii_case("temp") => ("sqlite_temp_master", "temp"),
                Some(_) => return Ok(resp),
            };

            let views_sql = format!(
                "SELECT name, sql FROM {catalog} \
                 WHERE type = 'view' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let Some(name) = clean_opt_cell(&row, 0) {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema: schema_name.to_string(),
                                name,
                                definition: clean_definition_cell(&row, 1),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let triggers_sql = format!(
                "SELECT name, tbl_name, sql FROM {catalog} \
                 WHERE type = 'trigger' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &triggers_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let Some(name) = clean_opt_cell(&row, 0) {
                            resp.triggers.push(DbObjectSummary {
                                kind: DbObjectKind::Trigger,
                                schema: schema_name.to_string(),
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: clean_opt_cell(&row, 1),
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list triggers: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }
        }
        EngineId::Postgres | EngineId::CockroachDb | EngineId::Redshift => {
            let pg_sys = ["pg_catalog", "information_schema", "pg_toast"];

            let view_pred = build_schema_predicate("schemaname", schema_ref, dialect, &pg_sys);
            let views_sql = format!(
                "SELECT schemaname, viewname, definition \
                 FROM pg_views \
                 WHERE {view_pred} AND schemaname NOT LIKE 'pg_temp_%' \
                 ORDER BY schemaname, viewname LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let proc_pred = build_schema_predicate("n.nspname", schema_ref, dialect, &pg_sys);
            let pg_proc_sql = format!(
                "SELECT n.nspname, p.proname, \
                        CASE WHEN p.prokind = 'p' THEN 'procedure' ELSE 'function' END, \
                        pg_catalog.pg_get_function_result(p.oid), \
                        l.lanname, \
                        pg_catalog.pg_get_functiondef(p.oid) \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
                 WHERE p.prokind IN ('f', 'p') AND {proc_pred} AND n.nspname NOT LIKE 'pg_temp_%' \
                 ORDER BY n.nspname, p.proname LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &pg_proc_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 5),
                                return_type: clean_opt_cell(&row, 3),
                                language: clean_opt_cell(&row, 4),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(_) => {
                    // Fallback for PostgreSQL wire-compatible engines without pg_get_functiondef.
                    let info_pred =
                        build_schema_predicate("routine_schema", schema_ref, dialect, &pg_sys);
                    let fallback_sql = format!(
                        "SELECT routine_schema, routine_name, routine_type, data_type, \
                                external_language, routine_definition \
                         FROM information_schema.routines \
                         WHERE {info_pred} \
                         ORDER BY routine_schema, routine_name LIMIT {limit}"
                    );
                    match run_internal_readonly_rows(rel, &ctx, &fallback_sql, limit).await {
                        Ok(rows) => {
                            for row in rows {
                                if let (Some(schema), Some(name)) =
                                    (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                                {
                                    resp.routines.push(DbObjectSummary {
                                        kind: parse_routine_kind(
                                            clean_opt_cell(&row, 2).as_deref(),
                                        ),
                                        schema,
                                        name,
                                        definition: clean_definition_cell(&row, 5),
                                        return_type: clean_opt_cell(&row, 3),
                                        language: clean_opt_cell(&row, 4),
                                        table_name: None,
                                    });
                                }
                            }
                        }
                        Err(err) => {
                            resp.warnings.push(format!(
                                "Failed to list routines: {}",
                                Redactor::redact(&err.to_string())
                            ));
                        }
                    }
                }
            }

            let trig_pred = build_schema_predicate("trigger_schema", schema_ref, dialect, &pg_sys);
            let trig_sql = format!(
                "SELECT trigger_schema, trigger_name, event_object_table, action_statement \
                 FROM information_schema.triggers \
                 WHERE {trig_pred} \
                 ORDER BY trigger_schema, trigger_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &trig_sql, limit).await {
                Ok(rows) => {
                    let mut seen: HashSet<(String, String, Option<String>)> = HashSet::new();
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            let tbl = clean_opt_cell(&row, 2);
                            if seen.insert((schema.clone(), name.clone(), tbl.clone())) {
                                resp.triggers.push(DbObjectSummary {
                                    kind: DbObjectKind::Trigger,
                                    schema,
                                    name,
                                    definition: clean_definition_cell(&row, 3),
                                    return_type: None,
                                    language: None,
                                    table_name: tbl,
                                });
                            }
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list triggers: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let seq_pred = build_schema_predicate("sequence_schema", schema_ref, dialect, &pg_sys);
            let seq_sql = format!(
                "SELECT sequence_schema, sequence_name, data_type \
                 FROM information_schema.sequences \
                 WHERE {seq_pred} \
                 ORDER BY sequence_schema, sequence_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.sequences.push(DbObjectSummary {
                                kind: DbObjectKind::Sequence,
                                schema,
                                name,
                                definition: None,
                                return_type: clean_opt_cell(&row, 2),
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list sequences: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }
        }
        EngineId::Mysql | EngineId::MariaDb | EngineId::TiDb => {
            let mysql_sys = ["information_schema", "mysql", "performance_schema", "sys"];

            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &mysql_sys);
            let views_sql = format!(
                "SELECT table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} \
                 ORDER BY table_schema, table_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let rout_pred =
                build_schema_predicate("routine_schema", schema_ref, dialect, &mysql_sys);
            let routines_sql = format!(
                "SELECT routine_schema, routine_name, routine_type, dtd_identifier, \
                        routine_body, routine_definition \
                 FROM information_schema.routines \
                 WHERE {rout_pred} \
                 ORDER BY routine_schema, routine_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &routines_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 5),
                                return_type: clean_opt_cell(&row, 3),
                                language: clean_opt_cell(&row, 4),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list routines: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let trig_pred =
                build_schema_predicate("trigger_schema", schema_ref, dialect, &mysql_sys);
            let trig_sql = format!(
                "SELECT trigger_schema, trigger_name, event_object_table, action_statement \
                 FROM information_schema.triggers \
                 WHERE {trig_pred} \
                 ORDER BY trigger_schema, trigger_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &trig_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.triggers.push(DbObjectSummary {
                                kind: DbObjectKind::Trigger,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 3),
                                return_type: None,
                                language: None,
                                table_name: clean_opt_cell(&row, 2),
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list triggers: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            if engine == EngineId::MariaDb {
                let seq_sql = format!(
                    "SELECT table_schema, table_name \
                     FROM information_schema.tables \
                     WHERE table_type = 'SEQUENCE' AND {view_pred} \
                     ORDER BY table_schema, table_name LIMIT {limit}"
                );
                if let Ok(rows) = run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.sequences.push(DbObjectSummary {
                                kind: DbObjectKind::Sequence,
                                schema,
                                name,
                                definition: None,
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
            }
        }
        EngineId::SqlServer => {
            let sys = ["INFORMATION_SCHEMA", "sys"];
            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &sys);
            let views_sql = format!(
                "SELECT TOP {limit} table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} \
                 ORDER BY table_schema, table_name"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let rout_pred = build_schema_predicate("routine_schema", schema_ref, dialect, &sys);
            let routines_sql = format!(
                "SELECT TOP {limit} routine_schema, routine_name, routine_type, data_type, \
                        routine_body, routine_definition \
                 FROM information_schema.routines \
                 WHERE {rout_pred} \
                 ORDER BY routine_schema, routine_name"
            );
            match run_internal_readonly_rows(rel, &ctx, &routines_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 5),
                                return_type: clean_opt_cell(&row, 3),
                                language: clean_opt_cell(&row, 4),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list routines: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let trig_pred = build_schema_predicate("s.name", schema_ref, dialect, &sys);
            let trig_sql = format!(
                "SELECT TOP {limit} s.name, tr.name, t.name, OBJECT_DEFINITION(tr.object_id) \
                 FROM sys.triggers tr \
                 JOIN sys.tables t ON tr.parent_id = t.object_id \
                 JOIN sys.schemas s ON t.schema_id = s.schema_id \
                 WHERE {trig_pred} \
                 ORDER BY s.name, tr.name"
            );
            match run_internal_readonly_rows(rel, &ctx, &trig_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.triggers.push(DbObjectSummary {
                                kind: DbObjectKind::Trigger,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 3),
                                return_type: None,
                                language: None,
                                table_name: clean_opt_cell(&row, 2),
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Triggers unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let seq_pred = build_schema_predicate("sequence_schema", schema_ref, dialect, &sys);
            let seq_sql = format!(
                "SELECT TOP {limit} sequence_schema, sequence_name, data_type \
                 FROM information_schema.sequences \
                 WHERE {seq_pred} \
                 ORDER BY sequence_schema, sequence_name"
            );
            match run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.sequences.push(DbObjectSummary {
                                kind: DbObjectKind::Sequence,
                                schema,
                                name,
                                definition: None,
                                return_type: clean_opt_cell(&row, 2),
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Sequences unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }
        }
        EngineId::Oracle => {
            let sys = ["SYS", "SYSTEM", "XDB", "MDSYS", "CTXSYS", "ORDSYS"];
            let owner_pred = build_schema_predicate("owner", schema_ref, dialect, &sys);
            let views_sql = format!(
                "SELECT owner, view_name, text FROM all_views \
                 WHERE {owner_pred} ORDER BY owner, view_name \
                 FETCH FIRST {limit} ROWS ONLY"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list Oracle views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let rout_sql = format!(
                "SELECT owner, object_name, object_type FROM all_procedures \
                 WHERE object_type IN ('FUNCTION', 'PROCEDURE') AND {owner_pred} \
                 ORDER BY owner, object_name FETCH FIRST {limit} ROWS ONLY"
            );
            match run_internal_readonly_rows(rel, &ctx, &rout_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                                schema,
                                name,
                                definition: None,
                                return_type: None,
                                language: Some("PL/SQL".to_string()),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Oracle routines unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let trig_sql = format!(
                "SELECT owner, trigger_name, table_name, trigger_body FROM all_triggers \
                 WHERE {owner_pred} ORDER BY owner, trigger_name \
                 FETCH FIRST {limit} ROWS ONLY"
            );
            match run_internal_readonly_rows(rel, &ctx, &trig_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.triggers.push(DbObjectSummary {
                                kind: DbObjectKind::Trigger,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 3),
                                return_type: None,
                                language: Some("PL/SQL".to_string()),
                                table_name: clean_opt_cell(&row, 2),
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Oracle triggers unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let seq_pred = build_schema_predicate("sequence_owner", schema_ref, dialect, &sys);
            let seq_sql = format!(
                "SELECT sequence_owner, sequence_name FROM all_sequences \
                 WHERE {seq_pred} ORDER BY sequence_owner, sequence_name \
                 FETCH FIRST {limit} ROWS ONLY"
            );
            match run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.sequences.push(DbObjectSummary {
                                kind: DbObjectKind::Sequence,
                                schema,
                                name,
                                definition: None,
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Oracle sequences unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }
        }
        EngineId::Snowflake => {
            let sys = ["INFORMATION_SCHEMA"];
            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &sys);
            let views_sql = format!(
                "SELECT table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} ORDER BY table_schema, table_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list Snowflake views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let fn_pred = build_schema_predicate("function_schema", schema_ref, dialect, &sys);
            let fn_sql = format!(
                "SELECT function_schema, function_name, data_type, function_language, \
                        function_definition \
                 FROM information_schema.functions \
                 WHERE {fn_pred} ORDER BY function_schema, function_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &fn_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: DbObjectKind::Function,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 4),
                                return_type: clean_opt_cell(&row, 2),
                                language: clean_opt_cell(&row, 3),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Snowflake functions unavailable: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let seq_pred = build_schema_predicate("sequence_schema", schema_ref, dialect, &sys);
            let seq_sql = format!(
                "SELECT sequence_schema, sequence_name, data_type \
                 FROM information_schema.sequences \
                 WHERE {seq_pred} ORDER BY sequence_schema, sequence_name LIMIT {limit}"
            );
            if let Ok(rows) = run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.sequences.push(DbObjectSummary {
                            kind: DbObjectKind::Sequence,
                            schema,
                            name,
                            definition: None,
                            return_type: clean_opt_cell(&row, 2),
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }

            resp.warnings
                .push("Snowflake does not expose SQL triggers.".to_string());
        }
        EngineId::DuckDb => {
            let sys = ["information_schema", "pg_catalog"];
            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &sys);
            let views_sql = format!(
                "SELECT table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} ORDER BY table_schema, table_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Failed to list DuckDB views: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            }

            let fn_pred = build_schema_predicate("schema_name", schema_ref, dialect, &sys);
            let fn_sql = format!(
                "SELECT schema_name, function_name, return_type, macro_definition \
                 FROM duckdb_functions() \
                 WHERE NOT internal AND function_type IN ('macro', 'table_macro') AND {fn_pred} \
                 ORDER BY schema_name, function_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &fn_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.routines.push(DbObjectSummary {
                                kind: DbObjectKind::Function,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 3),
                                return_type: clean_opt_cell(&row, 2),
                                language: Some("SQL".to_string()),
                                table_name: None,
                            });
                        }
                    }
                }
                Err(_) => {
                    resp.warnings.push(
                        "DuckDB macro/function inspection is unavailable on this engine version."
                            .to_string(),
                    );
                }
            }

            let seq_pred = build_schema_predicate("schema_name", schema_ref, dialect, &sys);
            let seq_sql = format!(
                "SELECT schema_name, sequence_name FROM duckdb_sequences() \
                 WHERE {seq_pred} ORDER BY schema_name, sequence_name LIMIT {limit}"
            );
            if let Ok(rows) = run_internal_readonly_rows(rel, &ctx, &seq_sql, limit).await {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.sequences.push(DbObjectSummary {
                            kind: DbObjectKind::Sequence,
                            schema,
                            name,
                            definition: None,
                            return_type: None,
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }

            resp.warnings
                .push("DuckDB does not support triggers.".to_string());
        }
        _ => {
            let sys = ["information_schema", "system", "pg_catalog"];
            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &sys);
            let views_sql = format!(
                "SELECT table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} ORDER BY table_schema, table_name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit).await {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(schema), Some(name)) =
                            (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                        {
                            resp.views.push(DbObjectSummary {
                                kind: DbObjectKind::View,
                                schema,
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    resp.warnings.push(format!(
                        "Views unavailable on {:?}: {}",
                        engine,
                        Redactor::redact(&err.to_string())
                    ));
                }
            }
            resp.warnings.push(format!(
                "Engine {:?} does not expose full routines/triggers/sequences catalog metadata.",
                engine
            ));
        }
    }

    Ok(resp)
}

/// Request payload for `list_active_sessions_ipc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListActiveSessionsRequest {
    pub connection_id: Uuid,
}

/// Active session or running query entry returned by `list_active_sessions_ipc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveDbSession {
    pub pid: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub database: Option<String>,
    pub state: String,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    pub query_preview: String,
    pub is_cairn_tracked: bool,
}

/// Response payload returned by `list_active_sessions_ipc`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListActiveSessionsResponse {
    pub sessions: Vec<ActiveDbSession>,
    pub warnings: Vec<String>,
}

fn redact_session_preview(raw: &str) -> String {
    let redacted = Redactor::redact(raw);
    let compact = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&compact, MAX_SESSION_QUERY_PREVIEW_CHARS)
}

fn server_process_to_active_session(entry: ServerProcessEntry) -> ActiveDbSession {
    let query_preview = redact_session_preview(
        entry
            .info
            .as_deref()
            .or(entry.command.as_deref())
            .unwrap_or(""),
    );
    let state = entry
        .state
        .or(entry.command)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "active".to_string());
    ActiveDbSession {
        pid: entry.id,
        user: entry.user,
        database: entry.database,
        state,
        duration_ms: entry.duration_ms,
        query_preview,
        is_cairn_tracked: false,
    }
}

/// Read-only activity monitor combining active `cairn`-tracked operations from `AppState`
/// with live database session/process inspection (redacted via `Redactor`).
pub async fn list_active_sessions_ipc_impl(
    state: &AppState,
    request: ListActiveSessionsRequest,
) -> CairnResult<ListActiveSessionsResponse> {
    let (driver, profile_id, environment, _conn_read_only) =
        lookup_connection(state, request.connection_id)
            .await
            .map_err(redact_cairn_error)?;
    let engine = driver.engine_id();
    let ctx = ExecutionContext::new(profile_id, environment, true);

    let mut sessions: Vec<ActiveDbSession> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 1. Always include active cairn-tracked operations from AppState (redacted via Redactor).
    let tracked = state.list_tracked_operations(request.connection_id).await;
    for op in tracked {
        let elapsed_ms = u64::try_from(op.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        sessions.push(ActiveDbSession {
            pid: format!("cairn:{}", op.request_id),
            user: Some("cairn".to_string()),
            database: None,
            state: op.state,
            duration_ms: Some(elapsed_ms),
            query_preview: redact_session_preview(&op.query_preview),
            is_cairn_tracked: true,
        });
    }

    // 2. Query live database sessions (strictly read-only, bounded to MAX_ACTIVE_SESSIONS).
    let limit = MAX_ACTIVE_SESSIONS;
    if let Some(rel) = driver.relational() {
        match engine {
            EngineId::Sqlite | EngineId::Libsql => {
                match run_internal_readonly_rows(rel, &ctx, "PRAGMA database_list", limit).await {
                    Ok(rows) => {
                        for row in rows {
                            let seq = clean_opt_cell(&row, 0).unwrap_or_else(|| "0".to_string());
                            let db_name =
                                clean_opt_cell(&row, 1).unwrap_or_else(|| "main".to_string());
                            let file_raw =
                                clean_opt_cell(&row, 2).unwrap_or_else(|| ":memory:".to_string());
                            sessions.push(ActiveDbSession {
                                pid: format!("sqlite-db-{seq}"),
                                user: Some("local".to_string()),
                                database: Some(db_name.clone()),
                                state: "attached".to_string(),
                                duration_ms: None,
                                query_preview: redact_session_preview(&format!(
                                    "PRAGMA database_list ({db_name}: {file_raw})"
                                )),
                                is_cairn_tracked: false,
                            });
                        }
                    }
                    Err(err) => {
                        warnings.push(format!(
                            "Failed to inspect SQLite database list: {}",
                            Redactor::redact(&err.to_string())
                        ));
                    }
                }
            }
            EngineId::Postgres | EngineId::CockroachDb | EngineId::Redshift => {
                let sql = format!(
                    "SELECT CAST(pid AS TEXT), usename, datname, COALESCE(state, 'unknown'), \
                            CAST(GREATEST(COALESCE(EXTRACT(EPOCH FROM (clock_timestamp() - query_start)) * 1000, 0), 0) AS BIGINT), \
                            COALESCE(query, '') \
                     FROM pg_stat_activity \
                     WHERE pid <> pg_backend_pid() \
                     ORDER BY query_start ASC NULLS LAST \
                     LIMIT {limit}"
                );
                match run_internal_readonly_rows(rel, &ctx, &sql, limit).await {
                    Ok(rows) => {
                        for row in rows {
                            if let Some(pid) = clean_opt_cell(&row, 0) {
                                let duration_ms = clean_opt_cell(&row, 4)
                                    .and_then(|v| v.parse::<i64>().ok())
                                    .and_then(|v| u64::try_from(v.max(0)).ok());
                                let query_raw = clean_opt_cell(&row, 5).unwrap_or_default();
                                sessions.push(ActiveDbSession {
                                    pid,
                                    user: clean_opt_cell(&row, 1),
                                    database: clean_opt_cell(&row, 2),
                                    state: clean_opt_cell(&row, 3)
                                        .unwrap_or_else(|| "unknown".to_string()),
                                    duration_ms,
                                    query_preview: redact_session_preview(&query_raw),
                                    is_cairn_tracked: false,
                                });
                            }
                        }
                    }
                    Err(pg_err) => match rel.list_processes(&ctx).await {
                        Ok(procs) => {
                            for entry in procs.into_iter().take(limit) {
                                sessions.push(server_process_to_active_session(entry));
                            }
                        }
                        Err(_) => {
                            warnings.push(format!(
                                "Live pg_stat_activity unavailable: {}",
                                Redactor::redact(&pg_err.to_string())
                            ));
                        }
                    },
                }
            }
            EngineId::Mysql | EngineId::MariaDb | EngineId::TiDb => {
                let sql = format!(
                    "SELECT CAST(ID AS CHAR), USER, DB, COALESCE(STATE, COMMAND, 'unknown'), \
                            TIME * 1000, COALESCE(INFO, COMMAND, '') \
                     FROM information_schema.processlist \
                     ORDER BY TIME DESC LIMIT {limit}"
                );
                match run_internal_readonly_rows(rel, &ctx, &sql, limit).await {
                    Ok(rows) => {
                        for row in rows {
                            if let Some(pid) = clean_opt_cell(&row, 0) {
                                let duration_ms = clean_opt_cell(&row, 4)
                                    .and_then(|v| v.parse::<i64>().ok())
                                    .and_then(|v| u64::try_from(v.max(0)).ok());
                                let query_raw = clean_opt_cell(&row, 5).unwrap_or_default();
                                sessions.push(ActiveDbSession {
                                    pid,
                                    user: clean_opt_cell(&row, 1),
                                    database: clean_opt_cell(&row, 2),
                                    state: clean_opt_cell(&row, 3)
                                        .unwrap_or_else(|| "unknown".to_string()),
                                    duration_ms,
                                    query_preview: redact_session_preview(&query_raw),
                                    is_cairn_tracked: false,
                                });
                            }
                        }
                    }
                    Err(_) => match rel.list_processes(&ctx).await {
                        Ok(procs) => {
                            for entry in procs.into_iter().take(limit) {
                                sessions.push(server_process_to_active_session(entry));
                            }
                        }
                        Err(err) => {
                            warnings.push(format!(
                                "Live processlist unavailable: {}",
                                Redactor::redact(&err.to_string())
                            ));
                        }
                    },
                }
            }
            _ => match rel.list_processes(&ctx).await {
                Ok(procs) => {
                    for entry in procs.into_iter().take(limit) {
                        sessions.push(server_process_to_active_session(entry));
                    }
                }
                Err(CairnError::Unsupported(_)) => {
                    warnings.push(format!(
                        "Live server session listing is not supported on {:?}; showing cairn-tracked operations only.",
                        engine
                    ));
                }
                Err(err) => {
                    warnings.push(format!(
                        "Live server session listing failed: {}",
                        Redactor::redact(&err.to_string())
                    ));
                }
            },
        }
    } else if let Some(doc) = driver.document() {
        match doc.list_processes(&ctx).await {
            Ok(procs) => {
                for entry in procs.into_iter().take(limit) {
                    sessions.push(server_process_to_active_session(entry));
                }
            }
            Err(CairnError::Unsupported(_)) => {
                warnings.push(format!(
                    "Live server session listing is not supported on {:?}; showing cairn-tracked operations only.",
                    engine
                ));
            }
            Err(err) => {
                warnings.push(format!(
                    "Live server session listing failed: {}",
                    Redactor::redact(&err.to_string())
                ));
            }
        }
    } else if let Some(kv) = driver.key_value() {
        match kv.list_clients(&ctx).await {
            Ok(procs) => {
                for entry in procs.into_iter().take(limit) {
                    sessions.push(server_process_to_active_session(entry));
                }
            }
            Err(CairnError::Unsupported(_)) => {
                warnings.push(format!(
                    "Live client listing is not supported on {:?}; showing cairn-tracked operations only.",
                    engine
                ));
            }
            Err(err) => {
                warnings.push(format!(
                    "Live client listing failed: {}",
                    Redactor::redact(&err.to_string())
                ));
            }
        }
    }

    Ok(ListActiveSessionsResponse { sessions, warnings })
}

/// Export all saved connection profiles as strictly non-secret JSON (never reads OS Keychain).
pub async fn export_profiles_json_impl(
    state: &AppState,
) -> CairnResult<ExportProfilesJsonResponse> {
    let started = Instant::now();
    let (json, count) = run_store_blocking(state.store.clone(), |store| {
        let profiles = store.profiles().list()?;
        let count = profiles.len();
        let json = store.profiles().export_profiles_json()?;
        Ok((json, count))
    })
    .await?;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ctx = ExecutionContext::new(Uuid::nil(), EnvironmentTag::Development, true);
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            EngineId::Sqlite,
            &format!("EXPORT_PROFILES_JSON (count={count})"),
            AuditOutcome::Succeeded,
            elapsed_ms,
            Some(count as u64),
            None,
        ))
        .await;

    Ok(ExportProfilesJsonResponse { json, count })
}

/// Import strictly validated non-secret connection profiles from JSON (strips unsafe TLS/SSH flags,
/// rejects secrets/prototype-pollution keys, regenerates conflicting IDs, and records audit event).
pub async fn import_profiles_json_impl(
    state: &AppState,
    raw_json: String,
) -> CairnResult<ImportProfilesResult> {
    let started = Instant::now();
    let res = run_store_blocking(state.store.clone(), move |store| {
        store.profiles().import_profiles_json(&raw_json)
    })
    .await;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ctx = ExecutionContext::new(Uuid::nil(), EnvironmentTag::Development, false);
    match res {
        Ok(result) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    EngineId::Sqlite,
                    &format!(
                        "IMPORT_PROFILES_JSON (imported={}, skipped={})",
                        result.imported_count, result.skipped_count
                    ),
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(result.imported_count as u64),
                    None,
                ))
                .await;
            Ok(result)
        }
        Err(err) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    EngineId::Sqlite,
                    "IMPORT_PROFILES_JSON",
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
    let security_target_changed = run_store_blocking(state.store.clone(), move |store| {
        let existing_opt = store.profiles().get(profile_id)?;
        let changed = existing_opt
            .as_ref()
            .is_some_and(|old| profile_security_target_changed(old, &profile));
        store.profiles().upsert(&profile)?;
        Ok(changed)
    })
    .await?;

    if security_target_changed {
        // Round-5 P0 #1: Purge all OS Keychain secrets bound to this profile whenever a
        // security-critical target attribute (engine, host/port, SSH bastion, TLS downgrade,
        // CA/invalid-cert relaxation, or Production downgrade) changes.
        for &kind in all_credential_kinds() {
            let _ = state.credentials.delete_secret(profile_id, kind).await;
        }
    }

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

fn deserialize_explicit_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

/// IPC payload for `update_app_settings` that preserves persisted `ai` and `mcp` sections
/// (and any other omitted optional fields) when the general Settings UI saves theme, locale,
/// Air-Gapped mode, or updater preferences.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpdateAppSettingsPayload {
    pub air_gapped: bool,
    pub default_page_size: u32,
    pub theme: String,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub ui_zoom_percent: Option<u16>,
    #[serde(default)]
    pub auto_check_updates: Option<bool>,
    #[serde(default)]
    pub update_channel: Option<String>,
    #[serde(default, deserialize_with = "deserialize_explicit_option")]
    pub update_feed_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_explicit_option")]
    pub skipped_update_version: Option<Option<String>>,
    #[serde(default)]
    pub ai: Option<AiSettings>,
    #[serde(default)]
    pub mcp: Option<McpSettings>,
}

pub fn get_app_settings_impl(state: &AppState) -> CairnResult<AppSettings> {
    state.store.settings().get()
}

pub fn update_app_settings_payload_impl(
    state: &AppState,
    payload: UpdateAppSettingsPayload,
) -> CairnResult<()> {
    let existing = state.store.settings().get()?;
    let merged = AppSettings {
        air_gapped: payload.air_gapped,
        default_page_size: payload.default_page_size,
        theme: payload.theme,
        locale: payload.locale.unwrap_or(existing.locale),
        ui_zoom_percent: payload
            .ui_zoom_percent
            .map(cairn_store::clamp_ui_zoom_percent)
            .unwrap_or(existing.ui_zoom_percent),
        auto_check_updates: payload
            .auto_check_updates
            .unwrap_or(existing.auto_check_updates),
        update_channel: payload.update_channel.unwrap_or(existing.update_channel),
        update_feed_url: payload.update_feed_url.unwrap_or(existing.update_feed_url),
        skipped_update_version: payload
            .skipped_update_version
            .unwrap_or(existing.skipped_update_version),
        ai: payload.ai.unwrap_or(existing.ai),
        mcp: payload.mcp.unwrap_or(existing.mcp),
    };
    state.store.settings().set(&merged)
}

pub fn update_app_settings_impl(state: &AppState, mut settings: AppSettings) -> CairnResult<()> {
    let existing = state.store.settings().get()?;
    if settings.ai == AiSettings::default() {
        settings.ai = existing.ai;
    }
    if settings.mcp == McpSettings::default() {
        settings.mcp = existing.mcp;
    }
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
    let settings = state.store.settings().get()?;
    let channel =
        normalize_update_channel(&settings.update_channel).unwrap_or_else(|_| "stable".to_string());
    let feed_url = settings
        .update_feed_url
        .clone()
        .unwrap_or_else(|| DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL.to_string());
    let effective = state.resolve_effective_security_policy()?;
    if let Err(mut blocked) =
        evaluate_update_check_preflight(&effective, updater_pubkey, current_version)
    {
        blocked.channel = channel;
        blocked.feed_url = feed_url;
        return Ok(*blocked);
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
            mode: UpdateCheckMode::SignedInApp,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel,
            feed_url,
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
        mode: UpdateCheckMode::SignedInApp,
        can_auto_install: false,
        release_notes: None,
        published_at: None,
        download_url: None,
        release_notes_url: None,
        checksum_sha256: None,
        channel,
        feed_url,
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
/// Falls back to a UID-scoped subdirectory inside `default_spill_dir()` (never shared `/tmp/cairn-exports`).
pub fn default_export_dir() -> PathBuf {
    if let Some(home_dir) = user_home_dir() {
        let downloads = home_dir.join("Downloads");
        if downloads.is_dir() {
            return downloads.join("cairn-exports");
        }
        return home_dir.join("cairn-exports");
    }
    default_spill_dir().join("exports")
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

fn reject_symlink_export_dest(dest_path: &Path) -> CairnResult<()> {
    match std::fs::symlink_metadata(dest_path) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::policy_denied(format!(
                    "refusing to overwrite symlink or reparse point `{}`",
                    dest_path.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(CairnError::invalid_input(format!(
                    "export destination `{}` exists and is not a regular file",
                    dest_path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CairnError::io(err)),
    }
}

fn finalize_atomic_export(tmp_path: &Path, dest_path: &Path) -> CairnResult<()> {
    if let Err(err) = reject_symlink_export_dest(dest_path) {
        let _ = std::fs::remove_file(tmp_path);
        return Err(err);
    }
    #[cfg(windows)]
    {
        if std::fs::symlink_metadata(dest_path).is_ok() {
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

    let raw_template = sql.clone();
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

    // Engines whose EXPLAIN never executes the query (read-only plan or dryRun only).
    let use_analyze = analyze.unwrap_or(false)
        && !matches!(
            engine,
            EngineId::Sqlite
                | EngineId::Libsql
                | EngineId::Redshift
                | EngineId::BigQuery
                | EngineId::ClickHouse
                | EngineId::SqlServer
                | EngineId::Cassandra
                | EngineId::Snowflake
                | EngineId::Athena
                | EngineId::Oracle
        );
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
    let raw_target_template = strip_leading_explain_clause(raw_template.trim(), dialect);
    let audit_cmd = if use_analyze {
        format!("EXPLAIN ANALYZE {raw_target_template}")
    } else {
        format!("EXPLAIN {raw_target_template}")
    };
    let policy_stmts = split_statements(&policy_sql, dialect);
    evaluate_and_audit_relational_policy(
        state,
        &ctx,
        engine,
        &policy_sql,
        &policy_stmts,
        &audit_cmd,
    )
    .await?;

    if use_analyze && environment.is_production() && !ctx.confirmed_dangerous {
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
                    &audit_cmd,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitTxCommands {
    pub begin: &'static str,
    pub commit: &'static str,
    pub rollback: &'static str,
}

/// Engine-appropriate explicit transaction wrapper commands for bulk imports and multi-statement
/// rollback recovery.
///
/// Returns `None` for stateless HTTP/CLI drivers (`DuckDb`, `Snowflake`, `Athena`, `BigQuery`,
/// `ClickHouse`, `CloudSpanner`, `Cassandra`, `Libsql`), `Oracle` (which does not accept bare
/// `BEGIN;`), and non-relational engines.
pub fn explicit_tx_commands_for_engine(engine: EngineId) -> Option<ExplicitTxCommands> {
    match engine {
        EngineId::SqlServer => Some(ExplicitTxCommands {
            begin: "BEGIN TRANSACTION;",
            commit: "COMMIT TRANSACTION;",
            rollback: "ROLLBACK TRANSACTION;",
        }),
        EngineId::Postgres
        | EngineId::CockroachDb
        | EngineId::Redshift
        | EngineId::Mysql
        | EngineId::MariaDb
        | EngineId::TiDb
        | EngineId::Sqlite => Some(ExplicitTxCommands {
            begin: "BEGIN",
            commit: "COMMIT",
            rollback: "ROLLBACK",
        }),
        EngineId::CloudSpanner
        | EngineId::ClickHouse
        | EngineId::BigQuery
        | EngineId::Cassandra
        | EngineId::Libsql
        | EngineId::DuckDb
        | EngineId::Snowflake
        | EngineId::Athena
        | EngineId::Oracle
        | EngineId::MongoDb
        | EngineId::Elasticsearch
        | EngineId::DynamoDb
        | EngineId::CouchDb
        | EngineId::CosmosDb
        | EngineId::Firestore
        | EngineId::Redis
        | EngineId::Valkey
        | EngineId::Memcached => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxControlKind {
    Begin,
    End,
}

/// Classify whether a single SQL statement begins or terminates an explicit session transaction.
///
/// Savepoint partial rollbacks (`ROLLBACK [WORK|TRANSACTION] TO [SAVEPOINT] ...`), Oracle PL/SQL
/// blocks (`BEGIN ... END;`), CQL batches, and `BEGIN ATOMIC` compound statements return `None`.
pub fn classify_tx_control_statement(sql: &str, dialect: SqlDialect) -> Option<TxControlKind> {
    let tokens: Vec<SqlToken> = lex_sql(sql, dialect)
        .into_iter()
        .filter(|tok| {
            !matches!(
                tok.kind,
                SqlTokenKind::Whitespace
                    | SqlTokenKind::LineComment
                    | SqlTokenKind::BlockComment
                    | SqlTokenKind::Semicolon
            )
        })
        .take(3)
        .collect();
    if tokens.first().is_none_or(|t| t.kind != SqlTokenKind::Word) {
        return None;
    }
    let word_at = |idx: usize| -> Option<String> {
        tokens
            .get(idx)
            .filter(|t| t.kind == SqlTokenKind::Word)
            .and_then(|t| sql.get(t.start..t.end))
            .map(|slice| slice.to_ascii_uppercase())
    };
    let first = word_at(0)?;
    let second = word_at(1);
    let third = word_at(2);

    match first.as_str() {
        "BEGIN" => {
            if matches!(dialect, SqlDialect::Oracle | SqlDialect::Cql)
                || second.as_deref() == Some("ATOMIC")
            {
                None
            } else {
                Some(TxControlKind::Begin)
            }
        }
        "START" if second.as_deref() == Some("TRANSACTION") => Some(TxControlKind::Begin),
        "COMMIT" => Some(TxControlKind::End),
        "END" if matches!(dialect, SqlDialect::Postgres | SqlDialect::Sqlite) => {
            Some(TxControlKind::End)
        }
        "ABORT" if dialect == SqlDialect::Postgres => Some(TxControlKind::End),
        "ROLLBACK" => {
            if second.as_deref() == Some("TO")
                || (matches!(second.as_deref(), Some("TRANSACTION") | Some("WORK"))
                    && third.as_deref() == Some("TO"))
            {
                None
            } else {
                Some(TxControlKind::End)
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn explain_sql_impl(
    state: &AppState,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
    params: Option<HashMap<String, ParamBindValue>>,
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

    if matches!(
        engine,
        EngineId::CloudSpanner
            | EngineId::BigQuery
            | EngineId::SqlServer
            | EngineId::Cassandra
            | EngineId::Oracle
    ) {
        let req_id = request_id.unwrap_or_else(Uuid::new_v4);
        let started = Instant::now();
        let plan = explain_sql_structured_impl(
            state,
            connection_id,
            target_sql.clone(),
            Some(use_analyze),
            confirmed_dangerous,
            Some(req_id),
            params,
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
            is_streaming: false,
            stream_error: None,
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
            is_streaming: false,
            stream_error: None,
        };
        return Ok(ExecuteSqlResponse {
            request_id: req_id,
            result: meta,
            results: vec![stmt_meta],
        });
    }

    if use_analyze
        && !matches!(
            engine,
            EngineId::Sqlite
                | EngineId::Libsql
                | EngineId::Redshift
                | EngineId::BigQuery
                | EngineId::ClickHouse
                | EngineId::Snowflake
                | EngineId::Athena
                | EngineId::Oracle
        )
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
        (EngineId::Redshift, _) => format!("EXPLAIN {target_sql}"),
        (EngineId::CockroachDb, _) => {
            if use_analyze {
                format!("EXPLAIN ANALYZE {target_sql}")
            } else {
                format!("EXPLAIN (VERBOSE) {target_sql}")
            }
        }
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
        (_, SqlDialect::DuckDb) => {
            if use_analyze {
                format!("EXPLAIN ANALYZE {target_sql}")
            } else {
                format!("EXPLAIN {target_sql}")
            }
        }
        (
            _,
            SqlDialect::ClickHouse
            | SqlDialect::BigQuery
            | SqlDialect::Cql
            | SqlDialect::TSql
            | SqlDialect::SpannerGoogleSql
            | SqlDialect::Snowflake
            | SqlDialect::Athena
            | SqlDialect::Oracle
            | SqlDialect::Ansi,
        ) => format!("EXPLAIN {target_sql}"),
    };

    execute_sql_impl(
        state,
        ExecuteSqlRequest {
            connection_id,
            sql: explain_sql,
            confirmed_dangerous,
            request_id,
            params,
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

    // Round-5 P2 #16: Audit the pre-bind SQL template (`&req.sql`) so bound PII parameter literals
    // are never persisted into query history/audit logs while still evaluating policy on bound SQL.
    evaluate_and_audit_relational_policy(
        state,
        &ctx,
        engine,
        &effective_sql,
        &statements,
        &req.sql,
    )
    .await?;

    state
        .register_cancel(request_id, req.connection_id, cancel_token)
        .await;
    state
        .register_tracked_operation(request_id, req.connection_id, "active", &req.sql)
        .await;

    let mut total_elapsed_ms: u64 = 0;
    let mut created_session_ids: Vec<Uuid> = Vec::new();
    let mut stmt_results: Vec<StatementResultMeta> = Vec::with_capacity(statements.len());
    let mut last_meta: Option<QueryResultMeta> = None;
    let mut active_progressive_handle: Option<Arc<ProgressiveArrowHandle>> = None;
    let explicit_tx_cmds = explicit_tx_commands_for_engine(engine);
    let mut script_opened_tx = false;

    let exec_result: CairnResult<(QueryResultMeta, Vec<StatementResultMeta>)> = async {
        for (statement_index, stmt) in statements.iter().enumerate() {
            let sql_preview = build_sql_preview(&stmt.raw_slice);

            // Enable progressive first-page streaming on single-statement read queries so
            // 1M–10M+ row scans render Page 0 in milliseconds while spilling the remainder in the background.
            if statements.len() == 1 && stmt.kind == cairn_core::StatementKind::Read {
                match rel.execute_query_progressive(&ctx, &stmt.raw_slice).await? {
                    ProgressiveExecutionOutcome::Streaming {
                        handle,
                        columns,
                        first_page_ms,
                    } => {
                        total_elapsed_ms = total_elapsed_ms.saturating_add(first_page_ms);
                        let status = handle.status();
                        let session_id = state
                            .register_progressive_session(req.connection_id, Arc::clone(&handle))
                            .await;
                        created_session_ids.push(session_id);
                        active_progressive_handle = Some(handle);

                        stmt_results.push(StatementResultMeta {
                            statement_index,
                            sql_preview,
                            result_id: Some(session_id),
                            columns: columns.clone(),
                            total_rows: status.total_rows,
                            rows_affected: None,
                            elapsed_ms: first_page_ms,
                            is_result_set: true,
                            is_streaming: status.is_streaming,
                            stream_error: status.error.clone(),
                        });

                        last_meta = Some(QueryResultMeta {
                            session_id: Some(session_id),
                            columns,
                            total_rows: status.total_rows,
                            rows_affected: None,
                            elapsed_ms: total_elapsed_ms,
                            is_result_set: true,
                            is_streaming: status.is_streaming,
                            stream_error: status.error,
                        });
                        continue;
                    }
                    ProgressiveExecutionOutcome::Complete(outcome) => match outcome {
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
                                is_streaming: false,
                                stream_error: None,
                            });

                            last_meta = Some(QueryResultMeta {
                                session_id: Some(session_id),
                                columns,
                                total_rows,
                                rows_affected: None,
                                elapsed_ms: total_elapsed_ms,
                                is_result_set: true,
                                is_streaming: false,
                                stream_error: None,
                            });
                            continue;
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
                                is_streaming: false,
                                stream_error: None,
                            });

                            last_meta = Some(QueryResultMeta {
                                session_id: None,
                                columns: Vec::new(),
                                total_rows: 0,
                                rows_affected: Some(rows_affected),
                                elapsed_ms: total_elapsed_ms,
                                is_result_set: false,
                                is_streaming: false,
                                stream_error: None,
                            });
                            continue;
                        }
                    },
                }
            }

            let outcome = rel.execute_query(&ctx, &stmt.raw_slice).await?;
            if statements.len() > 1 && explicit_tx_cmds.is_some() {
                match classify_tx_control_statement(&stmt.raw_slice, dialect) {
                    Some(TxControlKind::Begin) => script_opened_tx = true,
                    Some(TxControlKind::End) => script_opened_tx = false,
                    None => {}
                }
            }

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
                        is_streaming: false,
                        stream_error: None,
                    });

                    last_meta = Some(QueryResultMeta {
                        session_id: Some(session_id),
                        columns,
                        total_rows,
                        rows_affected: None,
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: true,
                        is_streaming: false,
                        stream_error: None,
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
                        is_streaming: false,
                        stream_error: None,
                    });

                    last_meta = Some(QueryResultMeta {
                        session_id: None,
                        columns: Vec::new(),
                        total_rows: 0,
                        rows_affected: Some(rows_affected),
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: false,
                        is_streaming: false,
                        stream_error: None,
                    });
                }
            }
        }
        let primary =
            last_meta.ok_or_else(|| CairnError::internal("no statement produced a result"))?;
        Ok((primary, stmt_results))
    }
    .await;

    if let Some(prog) = active_progressive_handle {
        // Keep cancel/activity registration alive while background streaming runs, then clean up
        // deterministically as soon as streaming finishes or is cancelled.
        let cancels = Arc::clone(&state.active_cancels);
        let owners = Arc::clone(&state.cancel_owners);
        let ops = Arc::clone(&state.tracked_operations);
        tokio::spawn(async move {
            let _ = prog.wait_stopped(Duration::from_secs(24 * 3600)).await;
            cancels.write().await.remove(&request_id);
            owners.write().await.remove(&request_id);
            ops.write().await.remove(&request_id);
        });
    } else {
        state.remove_cancel(request_id).await;
    }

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
            // If this multi-statement script opened an explicit transaction block and failed
            // before committing/rolling back, issue ROLLBACK so the connection (especially
            // PostgreSQL `25P02 current transaction is aborted`) is cleanly recovered.
            if script_opened_tx {
                if let Some(tx_cmds) = explicit_tx_cmds {
                    let rollback_ctx = ExecutionContext::new(profile_id, environment, read_only)
                        .with_confirmed_dangerous(true);
                    let _ = rel.execute_query(&rollback_ctx, tx_cmds.rollback).await;
                }
            }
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

pub async fn compute_column_stats_impl(
    state: &AppState,
    result_id: Uuid,
    column_index: usize,
    top_k: Option<usize>,
) -> CairnResult<ColumnStats> {
    let handle = state
        .get_arrow_session(result_id)
        .await
        .ok_or_else(|| CairnError::not_found("result session not found"))?;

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
    let clamped_limit = limit.min(MAX_PAGE_LIMIT);
    let handle = state
        .get_arrow_session(session_id)
        .await
        .ok_or_else(|| CairnError::not_found("result session not found"))?;

    let bytes = tokio::task::spawn_blocking(move || handle.read_slice_ipc(offset, clamped_limit))
        .await
        .map_err(|e| CairnError::internal(format!("arrow slice read task failed: {e}")))??;
    if bytes.len() > MAX_PAGE_SLICE_BYTES {
        return Err(CairnError::invalid_input(format!(
            "Arrow page slice ({} bytes) exceeds maximum IPC payload cap ({} bytes); request a smaller page limit",
            bytes.len(),
            MAX_PAGE_SLICE_BYTES
        )));
    }
    Ok(bytes)
}

fn stream_to_atomic_file<F>(
    target_dir: &Path,
    safe_name: &str,
    write_fn: F,
) -> CairnResult<ExportToFileResponse>
where
    F: FnOnce(&mut io::BufWriter<std::fs::File>) -> CairnResult<cairn_core::ExportSummary>,
{
    ensure_spill_dir(target_dir)?;

    let dest_path = target_dir.join(safe_name);
    reject_symlink_export_dest(&dest_path)?;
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
    let handle = state
        .get_arrow_session(result_id)
        .await
        .ok_or_else(|| CairnError::not_found("result session not found"))?;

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
        csv_formula_guard: csv_formula_guard.unwrap_or(true),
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

/// Stream a portable SQL dump (`CREATE TABLE` DDL + batched `INSERT INTO` rows) for
/// selected tables or the entire schema directly into a `0600` atomic file in O(1) RAM.
#[allow(clippy::too_many_arguments)]
pub async fn export_sql_dump_to_path_impl(
    state: &AppState,
    connection_id: Uuid,
    tables: Option<Vec<String>>,
    include_data: Option<bool>,
    target_dir: &Path,
    file_name: String,
    request_id: Option<Uuid>,
) -> CairnResult<ExportSqlDumpResponse> {
    let safe_name = sanitize_export_filename(&file_name)?;
    let (driver, profile_id, environment, conn_read_only) =
        lookup_connection(state, connection_id).await?;
    let (read_only, _policy) =
        resolve_effective_read_only(state, environment, conn_read_only).await?;
    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
    let dialect = rel.dialect();
    let dump_data = include_data.unwrap_or(true);

    let req_id = request_id.unwrap_or_else(Uuid::new_v4);
    let cancel = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_cancellation_token(cancel.clone());
    ctx.request_id = req_id;
    state
        .register_cancel(req_id, connection_id, cancel.clone())
        .await;

    let started = Instant::now();
    let schema = match rel.introspect_schema(&ctx).await {
        Ok(s) => s,
        Err(err) => {
            state.remove_cancel(req_id).await;
            return Err(err);
        }
    };

    let targets: Vec<(Option<String>, String)> = match tables.filter(|t| !t.is_empty()) {
        Some(requested) => {
            let mut out = Vec::new();
            for raw in requested {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let (ns_opt, tbl) = split_qualified_table_name(None, trimmed);
                let resolved_ns = ns_opt.or_else(|| {
                    schema.namespaces.iter().find_map(|ns| {
                        ns.tables
                            .iter()
                            .any(|t| t.name.eq_ignore_ascii_case(&tbl))
                            .then(|| {
                                (!ns.name.eq_ignore_ascii_case("main")
                                    && !ns.name.eq_ignore_ascii_case("default")
                                    && !ns.name.is_empty())
                                .then(|| ns.name.clone())
                            })
                            .flatten()
                    })
                });
                out.push((resolved_ns, tbl));
            }
            out
        }
        None => schema
            .namespaces
            .iter()
            .flat_map(|ns| {
                let ns_opt = (!ns.name.eq_ignore_ascii_case("main")
                    && !ns.name.eq_ignore_ascii_case("default")
                    && !ns.name.is_empty())
                .then(|| ns.name.clone());
                ns.tables.iter().filter_map(move |t| {
                    if t.kind.eq_ignore_ascii_case("VIEW") {
                        None
                    } else {
                        Some((ns_opt.clone(), t.name.clone()))
                    }
                })
            })
            .collect(),
    };

    if targets.is_empty() {
        state.remove_cancel(req_id).await;
        return Err(CairnError::invalid_input(
            "no tables available to export in SQL dump",
        ));
    }

    let dir_owned = target_dir.to_path_buf();
    let dest_path = dir_owned.join(&safe_name);
    let tmp_path = dir_owned.join(format!(".{safe_name}.{}.tmp", Uuid::new_v4().simple()));

    let header = format!("-- cairn SQL Dump\n-- Engine: {engine:?}\n-- Dialect: {dialect:?}\n\n");
    let init_dir = dir_owned.clone();
    let init_dest = dest_path.clone();
    let init_tmp = tmp_path.clone();
    let init_header = header.clone();
    let init_res = tokio::task::spawn_blocking(
        move || -> CairnResult<(io::BufWriter<std::fs::File>, u64)> {
            ensure_spill_dir(&init_dir)?;
            reject_symlink_export_dest(&init_dest)?;
            let file = create_private_temp_file(&init_tmp).map_err(|e| {
                let msg = format!(
                    "failed to create temporary SQL dump file `{}`: {e}",
                    init_tmp.display()
                );
                CairnError::io(io::Error::new(e.kind(), msg))
            })?;
            let mut writer = io::BufWriter::with_capacity(64 * 1024, file);
            writer
                .write_all(init_header.as_bytes())
                .map_err(CairnError::io)?;
            Ok((writer, init_header.len() as u64))
        },
    )
    .await
    .map_err(|e| CairnError::internal(format!("sql dump init task failed: {e}")))?;

    let (mut writer_opt, mut bytes_written) = match init_res {
        Ok((w, b)) => (Some(w), b),
        Err(err) => {
            state.remove_cancel(req_id).await;
            return Err(err);
        }
    };

    let mut tables_exported: u64 = 0;
    let mut rows_exported: u64 = 0;

    let dump_res: CairnResult<()> = async {
        for (ns_opt, table_name) in &targets {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let qualified_display = match ns_opt.as_deref() {
                Some(ns) => format!("{ns}.{table_name}"),
                None => table_name.clone(),
            };
            let ddl_text = match rel.get_table_ddl(&ctx, ns_opt.as_deref(), table_name).await {
                Ok(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        format!("-- DDL unavailable for {qualified_display}\n")
                    } else if trimmed.ends_with(';') {
                        format!("{trimmed}\n")
                    } else {
                        format!("{trimmed};\n")
                    }
                }
                Err(_) => format!("-- DDL unavailable for {qualified_display}\n"),
            };

            let section = format!("-- Table: {qualified_display}\n{ddl_text}\n");
            let mut w = writer_opt
                .take()
                .ok_or_else(|| CairnError::internal("SQL dump writer unavailable"))?;
            let (w_back, written) = tokio::task::spawn_blocking(move || -> CairnResult<(io::BufWriter<std::fs::File>, u64)> {
                w.write_all(section.as_bytes()).map_err(CairnError::io)?;
                Ok((w, section.len() as u64))
            })
            .await
            .map_err(|e| CairnError::internal(format!("sql dump DDL write failed: {e}")))??;
            writer_opt = Some(w_back);
            bytes_written = bytes_written.saturating_add(written);

            if dump_data {
                let qualified_ident = match ns_opt.as_deref() {
                    Some(ns) => format!(
                        "{}.{}",
                        quote_sql_identifier(ns, dialect),
                        quote_sql_identifier(table_name, dialect)
                    ),
                    None => quote_sql_identifier(table_name, dialect),
                };
                let select_sql = format!("SELECT * FROM {qualified_ident}");
                let select_stmts = split_statements(&select_sql, dialect);
                evaluate_and_audit_relational_policy(
                    state,
                    &ctx,
                    engine,
                    &select_sql,
                    &select_stmts,
                    &select_sql,
                )
                .await?;
                let outcome = rel.execute_query(&ctx, &select_sql).await?;
                if let RelationalExecutionOutcome::ResultSet { handle, .. } = outcome {
                    let mut w = writer_opt
                        .take()
                        .ok_or_else(|| CairnError::internal("SQL dump writer unavailable"))?;
                    let opts = ExportOptions {
                        table_name: Some(table_name.clone()),
                        dialect: Some(dialect),
                        csv_formula_guard: false,
                    };
                    let cancel_bg = cancel.clone();
                    let (w_back, summary) = tokio::task::spawn_blocking(move || -> CairnResult<(io::BufWriter<std::fs::File>, cairn_core::ExportSummary)> {
                        let summary =
                            handle.export_to_writer(ExportFormat::Sql, &opts, &mut w, &cancel_bg)?;
                        w.write_all(b"\n").map_err(CairnError::io)?;
                        Ok((w, summary))
                    })
                    .await
                    .map_err(|e| CairnError::internal(format!("sql dump rows write failed: {e}")))??;
                    writer_opt = Some(w_back);
                    rows_exported = rows_exported.saturating_add(summary.rows_exported);
                    bytes_written = bytes_written
                        .saturating_add(summary.bytes_written)
                        .saturating_add(1);
                }
            }

            tables_exported = tables_exported.saturating_add(1);
        }

        let w = writer_opt
            .take()
            .ok_or_else(|| CairnError::internal("SQL dump writer unavailable"))?;
        let tmp_fin = tmp_path.clone();
        let dest_fin = dest_path.clone();
        tokio::task::spawn_blocking(move || -> CairnResult<()> {
            let inner = w.into_inner().map_err(|err| {
                let io_err = err.into_error();
                CairnError::io(io::Error::new(
                    io_err.kind(),
                    format!("failed to flush SQL dump file: {io_err}"),
                ))
            })?;
            inner.sync_data().map_err(CairnError::io)?;
            drop(inner);
            finalize_atomic_export(&tmp_fin, &dest_fin)
        })
        .await
        .map_err(|e| CairnError::internal(format!("sql dump finalize task failed: {e}")))??;

        Ok(())
    }
    .await;

    if dump_res.is_err() {
        drop(writer_opt);
        let cleanup_tmp = tmp_path.clone();
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(&cleanup_tmp)).await;
    }

    state.remove_cancel(req_id).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let audit_cmd =
        format!("EXPORT_SQL_DUMP {safe_name} (tables={tables_exported}, data={dump_data})");

    match dump_res {
        Ok(()) => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &audit_cmd,
                    AuditOutcome::Succeeded,
                    elapsed_ms,
                    Some(rows_exported),
                    None,
                ))
                .await;
            Ok(ExportSqlDumpResponse {
                path: dest_path.to_string_lossy().into_owned(),
                tables_exported,
                rows_exported,
                bytes_written,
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

pub async fn export_sql_dump_to_file_impl(
    state: &AppState,
    connection_id: Uuid,
    tables: Option<Vec<String>>,
    include_data: Option<bool>,
    file_name: String,
    request_id: Option<Uuid>,
) -> CairnResult<ExportSqlDumpResponse> {
    let target_dir = default_export_dir();
    export_sql_dump_to_path_impl(
        state,
        connection_id,
        tables,
        include_data,
        &target_dir,
        file_name,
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
    let handle = state
        .get_arrow_session(result_id)
        .await
        .ok_or_else(|| CairnError::not_found("result session not found"))?;

    let (_owner_conn, profile_id, env, ro, engine) =
        resolve_session_audit_meta(state, result_id).await;
    let ctx = ExecutionContext::new(profile_id, env, ro);
    let opts = ExportOptions {
        table_name,
        dialect: dialect.as_deref().map(|d| resolve_sql_dialect(Some(d))),
        csv_formula_guard: csv_formula_guard.unwrap_or(true),
    };
    let cancel = CancellationToken::new();
    let started = Instant::now();

    let res = tokio::task::spawn_blocking(move || -> CairnResult<ExportSessionResponse> {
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
    .map_err(|e| CairnError::internal(format!("arrow export task failed: {e}")))?;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let audit_cmd = format!("EXPORT_RESULT_INLINE {format:?}");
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
    let handle = state
        .get_ndjson_session(result_id)
        .await
        .ok_or_else(|| CairnError::not_found("document result session not found"))?;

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
        csv_formula_guard: csv_formula_guard.unwrap_or(true),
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
    let handle = state
        .get_ndjson_session(result_id)
        .await
        .ok_or_else(|| CairnError::not_found("document result session not found"))?;

    let (_owner_conn, profile_id, env, ro, engine) =
        resolve_session_audit_meta(state, result_id).await;
    let ctx = ExecutionContext::new(profile_id, env, ro);
    let opts = ExportOptions {
        table_name,
        dialect: dialect.as_deref().map(|d| resolve_sql_dialect(Some(d))),
        csv_formula_guard: csv_formula_guard.unwrap_or(true),
    };
    let cancel = CancellationToken::new();
    let started = Instant::now();

    let res = tokio::task::spawn_blocking(move || -> CairnResult<ExportSessionResponse> {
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
    .map_err(|e| CairnError::internal(format!("ndjson export task failed: {e}")))?;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let audit_cmd = format!("EXPORT_NDJSON_INLINE {format:?}");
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

pub async fn get_result_session_status_impl(
    state: &AppState,
    session_id: Uuid,
) -> CairnResult<ProgressiveSessionStatus> {
    let session = state
        .get_arrow_session(session_id)
        .await
        .ok_or_else(|| CairnError::not_found("result session not found"))?;
    Ok(session.status())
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
    let tx_cmds = explicit_tx_commands_for_engine(engine);

    state
        .register_cancel(req_id, connection_id, cancel_token)
        .await;
    let started = Instant::now();
    let mut tx_started = false;
    let mut rows_imported: u64 = 0;
    let mut batches_executed: u64 = 0;

    let import_res: CairnResult<()> = async {
        if let Some(tx) = tx_cmds {
            rel.execute_query(&ctx, tx.begin).await?;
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
        if let Some(tx) = tx_cmds {
            rel.execute_query(&ctx, tx.commit).await?;
            tx_started = false;
        }
        Ok(())
    }
    .await;

    if import_res.is_err() && tx_started {
        if let Some(tx) = tx_cmds {
            let rollback_ctx = ExecutionContext::new(profile_id, environment, read_only)
                .with_confirmed_dangerous(true);
            let _ = rel.execute_query(&rollback_ctx, tx.rollback).await;
        }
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
    if fp.is_empty()
        || fp
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(CairnError::invalid_input(
            "SSH host key fingerprint must be non-empty and free of whitespace or control characters",
        ));
    }
    let kt = key_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ssh-ed25519")
        .to_string();
    if kt
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(CairnError::invalid_input(
            "SSH host key type must not contain whitespace or control characters",
        ));
    }
    let audit_host = host_port.clone();
    let audit_kt = kt.clone();
    let entry = run_store_blocking(state.store.clone(), move |store| {
        store.known_hosts().upsert(&host_port, &kt, &fp)
    })
    .await?;

    let ctx = ExecutionContext::new(Uuid::nil(), EnvironmentTag::Development, false);
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            EngineId::Sqlite,
            &format!("TRUST_KNOWN_HOST {audit_host} ({audit_kt})"),
            AuditOutcome::Succeeded,
            0,
            Some(1),
            None,
        ))
        .await;
    Ok(entry)
}

pub async fn remove_known_host_impl(
    state: &AppState,
    host: String,
    port: Option<u16>,
) -> CairnResult<bool> {
    let host_port = format_host_port(&host, port)?;
    let audit_host = host_port.clone();
    let removed = run_store_blocking(state.store.clone(), move |store| {
        store.known_hosts().remove(&host_port)
    })
    .await?;

    let ctx = ExecutionContext::new(Uuid::nil(), EnvironmentTag::Development, false);
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            EngineId::Sqlite,
            &format!("REMOVE_KNOWN_HOST {audit_host}"),
            AuditOutcome::Succeeded,
            0,
            Some(u64::from(removed)),
            None,
        ))
        .await;
    Ok(removed)
}

async fn build_mongodb_driver(
    state: &AppState,
    req: ConnectMongodbRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let endpoints = extract_endpoints_strict(&req.connection_uri, None)?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "MongoDB")?;

    let (effective_tls, allow_invalid_certs) =
        parse_mongo_uri_tls_flags(&req.connection_uri, req.tls_enabled);
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::MongoDb,
        &effective_policy,
        allow_invalid_certs,
    )
    .await?;

    let connection_uri = if let Some(pid) = req
        .profile_id
        .filter(|_| !uri_has_password(&req.connection_uri))
    {
        let keychain_allowed = verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::MongoDb,
                target_endpoints: endpoints,
                tls_enabled: effective_tls,
                tls_accept_invalid_certs: allow_invalid_certs,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?;
        if keychain_allowed {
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
            Zeroizing::new(inject_uri_credentials(
                &req.connection_uri,
                profile_user.as_deref(),
                pw_opt,
            ))
        } else {
            Zeroizing::new(req.connection_uri)
        }
    } else {
        Zeroizing::new(req.connection_uri)
    };

    let driver = MongoDriver::connect(MongoConnectOptions {
        connection_uri: (*connection_uri).clone(),
        default_database: req.default_database,
        read_only,
        prefer_secondary_read: req.prefer_secondary_read.unwrap_or(false),
        tls_enabled: req.tls_enabled,
        default_max_time_ms: req.default_max_time_ms,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: effective_tls,
        ssh_active: false,
    })
}

pub async fn connect_mongodb_impl(
    state: &AppState,
    req: ConnectMongodbRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_mongodb_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_elasticsearch_driver(
    state: &AppState,
    req: ConnectElasticsearchRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_https = req
        .endpoint_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://");
    let is_local = is_loopback_endpoint(&req.endpoint_url);
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(&effective_policy, Some(&req.endpoint_url), "Elasticsearch")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Elasticsearch,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let mode = req
        .auth_mode
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase);
    let has_inline_secret = req.password.as_deref().is_some_and(|s| !s.is_empty())
        || req.api_key.as_deref().is_some_and(|s| !s.is_empty())
        || req.bearer_token.as_deref().is_some_and(|s| !s.is_empty());
    let wants_auth = !matches!(mode.as_deref(), Some("none"))
        && (has_inline_secret
            || mode.is_some()
            || req
                .username
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty()));

    let keychain_allowed = if let Some(pid) =
        req.profile_id.filter(|_| wants_auth && !has_inline_secret)
    {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain Elasticsearch credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = extract_endpoints_strict(&req.endpoint_url, None)?;
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Elasticsearch,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let auth = match mode.as_deref() {
        Some("none") => ElasticsearchAuth::None,
        Some("api_key") => {
            let key = resolve_password_pinned(
                state,
                req.profile_id,
                req.api_key,
                CredentialKind::ApiToken,
                keychain_allowed,
            )
            .await?
            .ok_or_else(|| CairnError::auth_failed("Elasticsearch API key is required"))?;
            ElasticsearchAuth::ApiKey(key)
        }
        Some("bearer") => {
            let tok = match resolve_password_pinned(
                state,
                req.profile_id,
                req.bearer_token,
                CredentialKind::CloudCredential,
                keychain_allowed,
            )
            .await?
            {
                Some(t) => t,
                None => resolve_password_pinned(
                    state,
                    req.profile_id,
                    None,
                    CredentialKind::ApiToken,
                    keychain_allowed,
                )
                .await?
                .ok_or_else(|| CairnError::auth_failed("Elasticsearch bearer token is required"))?,
            };
            ElasticsearchAuth::Bearer(tok)
        }
        Some("basic") => {
            let user = req
                .username
                .filter(|u| !u.trim().is_empty())
                .ok_or_else(|| {
                    CairnError::auth_failed("Elasticsearch Basic auth requires username")
                })?;
            let pw = resolve_password_pinned(
                state,
                req.profile_id,
                req.password,
                CredentialKind::DatabasePassword,
                keychain_allowed,
            )
            .await?
            .unwrap_or_else(|| SecretString::new(String::new()));
            ElasticsearchAuth::Basic {
                username: user,
                password: pw,
            }
        }
        _ => {
            if let Some(key) = resolve_password_pinned(
                state,
                req.profile_id,
                req.api_key,
                CredentialKind::ApiToken,
                keychain_allowed,
            )
            .await?
            {
                ElasticsearchAuth::ApiKey(key)
            } else if let Some(tok) = resolve_password_pinned(
                state,
                req.profile_id,
                req.bearer_token,
                CredentialKind::CloudCredential,
                keychain_allowed,
            )
            .await?
            {
                ElasticsearchAuth::Bearer(tok)
            } else if let Some(user) = req.username.filter(|u| !u.trim().is_empty()) {
                let pw = resolve_password_pinned(
                    state,
                    req.profile_id,
                    req.password,
                    CredentialKind::DatabasePassword,
                    keychain_allowed,
                )
                .await?
                .unwrap_or_else(|| SecretString::new(String::new()));
                ElasticsearchAuth::Basic {
                    username: user,
                    password: pw,
                }
            } else {
                ElasticsearchAuth::None
            }
        }
    };

    let driver = ElasticsearchDriver::connect(ElasticsearchConnectOptions {
        endpoint_url: req.endpoint_url,
        auth,
        tunnel_local_addr: None,
        tls,
        read_only,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
        io_timeout_ms: clamp_timeout_ms(req.io_timeout_ms, timeout_cap),
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_elasticsearch_impl(
    state: &AppState,
    req: ConnectElasticsearchRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_elasticsearch_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_dynamodb_driver(
    state: &AppState,
    req: ConnectDynamodbRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_local = req
        .endpoint_url
        .as_deref()
        .is_some_and(is_loopback_endpoint);
    let is_https = match req.endpoint_url.as_deref().map(str::trim) {
        None | Some("") => true,
        Some(u) => u.to_ascii_lowercase().starts_with("https://"),
    };
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(
        &effective_policy,
        req.endpoint_url.as_deref(),
        "Amazon DynamoDB",
    )?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::DynamoDb,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;
    let cloud_iam_active = has_active_cloud_iam(effective_cloud_auth.as_ref());

    let needs_keychain = req.profile_id.is_some()
        && (req.secret_access_key.as_deref().is_none_or(str::is_empty) || cloud_iam_active);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain AWS DynamoDB credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = match req
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ep) => extract_endpoints_strict(ep, None)?,
            None => Vec::new(),
        };
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::DynamoDb,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: Some(&req.region),
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let (access_key_id, secret_access_key, session_token) = if cloud_iam_active
        && (req.access_key_id.trim().is_empty()
            || req.secret_access_key.as_deref().is_none_or(str::is_empty))
    {
        let fallback = keychain_allowed.then(|| Arc::clone(&state.credentials));
        let cred_overlay = InlineOverlayCredentialProvider::new(fallback)
            .with_secret_opt(
                CredentialKind::AwsAccessKeyId,
                (!req.access_key_id.trim().is_empty()).then(|| req.access_key_id.clone()),
            )
            .with_secret_opt(CredentialKind::AwsSecretAccessKey, req.secret_access_key)
            .with_secret_opt(CredentialKind::AwsSessionToken, req.session_token);
        let cfg = ConnectionConfig {
            profile_id,
            name: format!("dynamodb-{}", req.region),
            engine: EngineId::DynamoDb,
            environment,
            read_only,
            host: req.endpoint_url.clone(),
            port: Some(443),
            database: None,
            username: None,
            file_path: None,
            tls_enabled: is_https,
            ssh_enabled: false,
            extra_options_json: None,
            cloud_auth: effective_cloud_auth,
        };
        let runtime = CloudIamRuntimeOptions {
            air_gapped: effective_policy.air_gapped,
            token_cache: Some(Arc::clone(&state.cloud_tokens)),
            ..CloudIamRuntimeOptions::default()
        };
        let cancel = CancellationToken::new();
        let aws = resolve_aws_credentials(&cfg, &cred_overlay, &runtime, &cancel)
            .await
            .map_err(redact_cairn_error)?;
        (aws.access_key_id, aws.secret_access_key, aws.session_token)
    } else {
        let ak = if !req.access_key_id.trim().is_empty() {
            req.access_key_id
        } else {
            resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::AwsAccessKeyId,
                keychain_allowed,
            )
            .await?
            .map(|s| s.expose().trim().to_string())
            .unwrap_or_default()
        };
        let sk = match resolve_password_pinned(
            state,
            req.profile_id,
            req.secret_access_key,
            CredentialKind::AwsSecretAccessKey,
            keychain_allowed,
        )
        .await?
        {
            Some(s) => s,
            None => match resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::CloudCredential,
                keychain_allowed,
            )
            .await?
            {
                Some(s) => s,
                None => resolve_password_pinned(
                    state,
                    req.profile_id,
                    None,
                    CredentialKind::DatabasePassword,
                    keychain_allowed,
                )
                .await?
                .ok_or_else(|| {
                    CairnError::auth_failed(
                        "DynamoDB requires secretAccessKey (provide inline or store in OS Keychain)",
                    )
                })?,
            },
        };
        let st = match resolve_password_pinned(
            state,
            req.profile_id,
            req.session_token,
            CredentialKind::AwsSessionToken,
            keychain_allowed,
        )
        .await?
        {
            Some(s) => Some(s),
            None => {
                resolve_password_pinned(
                    state,
                    req.profile_id,
                    None,
                    CredentialKind::ApiToken,
                    keychain_allowed,
                )
                .await?
            }
        };
        (ak, sk, st)
    };

    let driver = DynamoDbDriver::connect(DynamoDbConnectOptions {
        region: req.region,
        access_key_id,
        secret_access_key,
        session_token,
        endpoint_url: req.endpoint_url,
        tunnel_local_addr: None,
        tls,
        read_only,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
        io_timeout_ms: clamp_timeout_ms(req.io_timeout_ms, timeout_cap),
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_dynamodb_impl(
    state: &AppState,
    req: ConnectDynamodbRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_dynamodb_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_couchdb_driver(
    state: &AppState,
    req: ConnectCouchdbRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_https = req
        .endpoint_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://");
    let is_local = is_loopback_endpoint(&req.endpoint_url);
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(&effective_policy, Some(&req.endpoint_url), "CouchDB")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::CouchDb,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let has_inline_secret = req.password.as_deref().is_some_and(|s| !s.is_empty())
        || req.bearer_token.as_deref().is_some_and(|s| !s.is_empty());
    let wants_auth = has_inline_secret
        || req
            .username
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty());

    let keychain_allowed = if let Some(pid) =
        req.profile_id.filter(|_| wants_auth && !has_inline_secret)
    {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain CouchDB credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = extract_endpoints_strict(&req.endpoint_url, None)?;
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::CouchDb,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let auth = if let Some(tok) = resolve_password_pinned(
        state,
        req.profile_id,
        req.bearer_token,
        CredentialKind::ApiToken,
        keychain_allowed,
    )
    .await?
    {
        CouchDbAuth::Bearer(tok)
    } else if let Some(user) = req.username.filter(|u| !u.trim().is_empty()) {
        let pw = resolve_password_pinned(
            state,
            req.profile_id,
            req.password,
            CredentialKind::DatabasePassword,
            keychain_allowed,
        )
        .await?
        .unwrap_or_else(|| SecretString::new(String::new()));
        CouchDbAuth::Basic {
            username: user,
            password: pw,
        }
    } else {
        CouchDbAuth::None
    };

    let driver = CouchDbDriver::connect(CouchDbConnectOptions {
        endpoint_url: req.endpoint_url,
        default_database: req.default_database,
        auth,
        tunnel_local_addr: None,
        tls,
        read_only,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
        io_timeout_ms: clamp_timeout_ms(req.io_timeout_ms, timeout_cap),
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_couchdb_impl(
    state: &AppState,
    req: ConnectCouchdbRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_couchdb_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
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
    state
        .register_tracked_operation(request_id, req.connection_id, "active", &audit_cmd)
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
    state
        .register_tracked_operation(request_id, req.connection_id, "active", &audit_cmd)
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
    let audit_cmd = format!(
        "db.{database}.{collection}.insertOne(<{} bytes>)",
        document_json.len()
    );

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
    let audit_cmd = format!(
        "db.{database}.{collection}.replaceOne(<{} bytes filter>, <{} bytes doc>)",
        filter_json.len(),
        replacement_json.len()
    );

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
    let audit_cmd = format!(
        "db.{database}.{collection}.deleteOne(<{} bytes filter>)",
        filter_json.len()
    );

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
    let clamped_limit = limit.min(MAX_PAGE_LIMIT);
    let handle = state
        .get_ndjson_session(session_id)
        .await
        .ok_or_else(|| CairnError::not_found("document result session not found"))?;
    let bytes = tokio::task::spawn_blocking(move || handle.read_slice_bytes(offset, clamped_limit))
        .await
        .map_err(|e| CairnError::internal(format!("ndjson slice task failed: {e}")))??;
    if bytes.len() > MAX_PAGE_SLICE_BYTES {
        return Err(CairnError::invalid_input(format!(
            "NDJSON page slice ({} bytes) exceeds maximum IPC payload cap ({} bytes); request a smaller page limit",
            bytes.len(),
            MAX_PAGE_SLICE_BYTES
        )));
    }
    Ok(bytes)
}

pub async fn close_ndjson_session_impl(state: &AppState, session_id: Uuid) -> CairnResult<()> {
    state.remove_ndjson_session(session_id).await;
    Ok(())
}

async fn build_redis_driver(
    state: &AppState,
    req: ConnectRedisRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let engine = match req.engine.unwrap_or(EngineId::Redis) {
        EngineId::Redis | EngineId::Valkey => req.engine.unwrap_or(EngineId::Redis),
        other => {
            return Err(CairnError::invalid_input(format!(
                "connect_redis supports redis or valkey (got {other:?})"
            )));
        }
    };

    let mut topology = req.topology;
    let (all_endpoints, has_insecure_tls) = match &topology {
        RedisTopologyConfig::Standalone { url } => (
            extract_endpoints_strict(url, None)?,
            redis_url_has_insecure_fragment(url),
        ),
        RedisTopologyConfig::Cluster { nodes } => {
            let mut eps = Vec::new();
            let mut insecure = false;
            for n in nodes {
                eps.extend(extract_endpoints_strict(n, None)?);
                if redis_url_has_insecure_fragment(n) {
                    insecure = true;
                }
            }
            (eps, insecure)
        }
        RedisTopologyConfig::Sentinel { sentinels, .. } => {
            let mut eps = Vec::new();
            let mut insecure = false;
            for s in sentinels {
                eps.extend(extract_endpoints_strict(s, None)?);
                if redis_url_has_insecure_fragment(s) {
                    insecure = true;
                }
            }
            (eps, insecure)
        }
    };

    enforce_air_gap_for_endpoints(&effective_policy, &all_endpoints, "Redis / Valkey")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        engine,
        &effective_policy,
        has_insecure_tls,
    )
    .await?;

    let tls_active = match &topology {
        RedisTopologyConfig::Standalone { url } => {
            url.trim().to_ascii_lowercase().starts_with("rediss://")
        }
        RedisTopologyConfig::Cluster { nodes } => {
            !nodes.is_empty()
                && nodes
                    .iter()
                    .all(|n| n.trim().to_ascii_lowercase().starts_with("rediss://"))
        }
        RedisTopologyConfig::Sentinel { sentinels, .. } => {
            !sentinels.is_empty()
                && sentinels
                    .iter()
                    .all(|n| n.trim().to_ascii_lowercase().starts_with("rediss://"))
        }
    };

    if let Some(pid) = req.profile_id {
        let (needs_password, needs_profile_user) = match &topology {
            RedisTopologyConfig::Standalone { url } => {
                (!uri_has_password(url), !uri_has_password(url))
            }
            RedisTopologyConfig::Cluster { nodes } => {
                let any_no_pw = nodes.iter().any(|node| !uri_has_password(node));
                (any_no_pw, any_no_pw)
            }
            RedisTopologyConfig::Sentinel {
                username, password, ..
            } => (
                password.as_deref().is_none_or(str::is_empty),
                username.as_deref().map(str::trim).is_none_or(str::is_empty),
            ),
        };

        let keychain_allowed = if needs_password {
            verify_profile_pinning_for_keychain(
                state,
                &KeychainPinCheck {
                    profile_id: pid,
                    engine,
                    target_endpoints: all_endpoints,
                    tls_enabled: tls_active,
                    tls_accept_invalid_certs: has_insecure_tls,
                    tls_ca_cert_pem: None,
                    region: None,
                    ssh_host: None,
                    ssh_port: None,
                    using_ssh_keychain: false,
                },
            )
            .await?
        } else {
            false
        };

        let profile_user = if needs_profile_user {
            run_store_blocking(state.store.clone(), move |store| {
                Ok(store.profiles().get(pid)?.and_then(|p| p.username))
            })
            .await?
        } else {
            None
        };
        let secret = if needs_password && keychain_allowed {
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
                let injected =
                    Zeroizing::new(inject_uri_credentials(url, profile_user.as_deref(), pw_opt));
                *url = (*injected).clone();
            }
            RedisTopologyConfig::Cluster { nodes } => {
                for node in nodes.iter_mut() {
                    let injected = Zeroizing::new(inject_uri_credentials(
                        node,
                        profile_user.as_deref(),
                        pw_opt,
                    ));
                    *node = (*injected).clone();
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
                        let pw_buf = Zeroizing::new(pw.to_string());
                        *password = Some((*pw_buf).clone());
                    }
                }
            }
        }
    }

    let driver = RedisDriver::connect(RedisConnectOptions {
        engine,
        topology,
        read_only,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active: false,
    })
}

pub async fn connect_redis_impl(
    state: &AppState,
    req: ConnectRedisRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_redis_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_memcached_driver(
    state: &AppState,
    req: ConnectMemcachedRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let port = req.port.unwrap_or(11211);
    let tls = req.tls.unwrap_or_default();

    let endpoints = extract_endpoints_strict(&req.host, Some(port))?;
    enforce_air_gap_for_endpoints(&effective_policy, &endpoints, "Memcached")?;

    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Memcached,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let tls_active = tls.enabled;
    let driver = MemcachedDriver::connect(MemcachedConnectOptions {
        host: req.host,
        port,
        tunnel_local_addr: None,
        tls,
        read_only,
        connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
        io_timeout_ms: clamp_timeout_ms(req.io_timeout_ms, timeout_cap),
    })
    .await?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active: false,
    })
}

pub async fn connect_memcached_impl(
    state: &AppState,
    req: ConnectMemcachedRequest,
) -> CairnResult<ConnectResponse> {
    let built = build_memcached_driver(state, req, None).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_duckdb_driver(
    state: &AppState,
    req: ConnectDuckdbRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let effective_http_endpoint = req
        .endpoint_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            req.file_path
                .as_deref()
                .map(str::trim)
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        })
        .map(str::to_string);

    let (tls, tls_active, auth_token, file_path) = if let Some(ref ep) = effective_http_endpoint {
        let is_https = ep.to_ascii_lowercase().starts_with("https://");
        let is_local = is_loopback_endpoint(ep);
        let tls = req.tls.unwrap_or_else(|| TlsConfig {
            enabled: is_https,
            ..TlsConfig::default()
        });
        enforce_air_gap_for_endpoint(&effective_policy, Some(ep), "DuckDB HTTP")?;
        enforce_and_audit_tls_policy(
            state,
            profile_id,
            environment,
            read_only,
            EngineId::DuckDb,
            &effective_policy,
            tls.accept_invalid_certs,
        )
        .await?;

        let needs_keychain =
            req.profile_id.is_some() && req.auth_token.as_deref().is_none_or(str::is_empty);
        let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
            if !is_https && !is_local {
                return Err(CairnError::policy_denied(
                    "refusing to transmit OS Keychain DuckDB API token over plaintext HTTP to a non-loopback host",
                ));
            }
            let endpoints = extract_endpoints_strict(ep, None)?;
            verify_profile_pinning_for_keychain(
                state,
                &KeychainPinCheck {
                    profile_id: pid,
                    engine: EngineId::DuckDb,
                    target_endpoints: endpoints,
                    tls_enabled: is_https,
                    tls_accept_invalid_certs: tls.accept_invalid_certs,
                    tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                    region: None,
                    ssh_host: None,
                    ssh_port: None,
                    using_ssh_keychain: false,
                },
            )
            .await?
        } else {
            false
        };
        let token = resolve_password_pinned(
            state,
            req.profile_id,
            req.auth_token,
            CredentialKind::ApiToken,
            keychain_allowed,
        )
        .await?;
        (tls, is_https, token, None)
    } else {
        let normalized = req.file_path.as_deref().map(normalize_sqlite_path);
        if let Some(ref p) = normalized {
            if !p.is_empty() && !p.eq_ignore_ascii_case(":memory:") {
                let path_buf = PathBuf::from(p);
                let data_dir = state.resolve_data_dir();
                tokio::task::spawn_blocking(move || -> CairnResult<()> {
                    if is_internal_cairn_store_path(&path_buf, &data_dir) {
                        return Err(CairnError::policy_denied(
                            "opening cairn's internal metadata database (`cairn.sqlite`) as a user connection is forbidden",
                        ));
                    }
                    reject_sqlite_symlink_or_non_regular(&path_buf)?;
                    Ok(())
                })
                .await
                .map_err(|e| {
                    CairnError::internal(format!("DuckDB path validation worker failed: {e}"))
                })??;
            }
        }
        (req.tls.unwrap_or_default(), false, None, normalized)
    };

    let driver = DuckDbDriver::connect(DuckDbConnectOptions {
        file_path,
        endpoint_url: effective_http_endpoint,
        auth_token,
        cli_path: None,
        read_only,
        air_gapped: effective_policy.air_gapped,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: timeout_cap,
    })
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active,
        ssh_active: false,
    })
}

pub async fn connect_duckdb_impl(
    state: &AppState,
    req: ConnectDuckdbRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_duckdb_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_snowflake_driver(
    state: &AppState,
    req: ConnectSnowflakeRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;

    let account = if !req.account.trim().is_empty() {
        req.account.trim().to_string()
    } else {
        effective_cloud_auth
            .as_ref()
            .and_then(|c| c.snowflake_account.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                CairnError::invalid_input("Snowflake requires a non-empty account identifier")
            })?
    };

    let is_local = req
        .endpoint_url
        .as_deref()
        .is_some_and(is_loopback_endpoint);
    let is_https = match req.endpoint_url.as_deref().map(str::trim) {
        None | Some("") => true,
        Some(u) => u.to_ascii_lowercase().starts_with("https://"),
    };
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(&effective_policy, req.endpoint_url.as_deref(), "Snowflake")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Snowflake,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_keychain = req.profile_id.is_some()
        && req.private_key_pem.as_deref().is_none_or(str::is_empty)
        && req.auth_token.as_deref().is_none_or(str::is_empty)
        && req.password.as_deref().is_none_or(str::is_empty);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain Snowflake credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = match req
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ep) => extract_endpoints_strict(ep, None)?,
            None => Vec::new(),
        };
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Snowflake,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let pem_opt = resolve_password_pinned(
        state,
        req.profile_id,
        req.private_key_pem,
        CredentialKind::SnowflakePrivateKeyPem,
        keychain_allowed,
    )
    .await?;

    let auth = if let Some(private_key_pem) = pem_opt {
        let username = req
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CairnError::invalid_input(
                    "Snowflake Key-Pair JWT authentication requires a non-empty `username`",
                )
            })?
            .to_string();
        SnowflakeAuth::KeyPairJwt {
            username,
            private_key_pem,
            public_key_fp_sha256: None,
        }
    } else {
        let inline_token = req
            .auth_token
            .filter(|s| !s.is_empty())
            .or_else(|| req.password.filter(|s| !s.is_empty()));
        let token = match resolve_password_pinned(
            state,
            req.profile_id,
            inline_token,
            CredentialKind::ApiToken,
            keychain_allowed,
        )
        .await?
        {
            Some(t) => t,
            None => resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::DatabasePassword,
                keychain_allowed,
            )
            .await?
            .ok_or_else(|| {
                CairnError::auth_failed(
                    "Snowflake requires a PAT/OAuth Bearer token or RSA Private Key PEM (provide inline or store in OS Keychain)",
                )
            })?,
        };
        SnowflakeAuth::BearerToken {
            token,
            token_type: None,
        }
    };

    let warehouse = req.warehouse.or_else(|| {
        effective_cloud_auth
            .as_ref()
            .and_then(|c| c.snowflake_warehouse.clone())
    });
    let role = req.role.or_else(|| {
        effective_cloud_auth
            .as_ref()
            .and_then(|c| c.snowflake_role.clone())
    });

    let driver = SnowflakeDriver::connect(SnowflakeConnectOptions {
        account,
        auth,
        warehouse,
        database: req.database,
        schema: req.schema,
        role,
        endpoint_url: req.endpoint_url,
        read_only,
        air_gapped: effective_policy.air_gapped,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: timeout_cap,
        poll_interval: None,
    })
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_snowflake_impl(
    state: &AppState,
    req: ConnectSnowflakeRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_snowflake_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_athena_driver(
    state: &AppState,
    req: ConnectAthenaRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;

    let region = if !req.region.trim().is_empty() {
        req.region.trim().to_string()
    } else {
        effective_cloud_auth
            .as_ref()
            .and_then(|c| c.aws_region.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("us-east-1")
            .to_string()
    };

    let is_local = req
        .endpoint_url
        .as_deref()
        .is_some_and(is_loopback_endpoint);
    let is_https = match req.endpoint_url.as_deref().map(str::trim) {
        None | Some("") => true,
        Some(u) => u.to_ascii_lowercase().starts_with("https://"),
    };
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(
        &effective_policy,
        req.endpoint_url.as_deref(),
        "Amazon Athena",
    )?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Athena,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_keychain = req.profile_id.is_some()
        && (req.access_key_id.as_deref().is_none_or(str::is_empty)
            || req.secret_access_key.as_deref().is_none_or(str::is_empty));
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain AWS Athena credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = match req
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ep) => extract_endpoints_strict(ep, None)?,
            None => Vec::new(),
        };
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Athena,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: Some(&region),
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let fallback = keychain_allowed.then(|| Arc::clone(&state.credentials));
    let mut cred_overlay = InlineOverlayCredentialProvider::new(fallback)
        .with_secret_opt(CredentialKind::AwsAccessKeyId, req.access_key_id)
        .with_secret_opt(CredentialKind::AwsSecretAccessKey, req.secret_access_key)
        .with_secret_opt(CredentialKind::AwsSessionToken, req.session_token);
    if !cred_overlay.has_inline(CredentialKind::AwsSecretAccessKey) && keychain_allowed {
        if let Some(legacy) = resolve_password_pinned(
            state,
            req.profile_id,
            None,
            CredentialKind::CloudCredential,
            true,
        )
        .await?
        {
            cred_overlay = cred_overlay.with_secret_opt(
                CredentialKind::AwsSecretAccessKey,
                Some(legacy.expose().to_string()),
            );
        }
    }

    let mut merged_ca = effective_cloud_auth.unwrap_or_default();
    merged_ca.provider = Some(CloudProvider::Aws);
    if merged_ca.auth_mode == CloudAuthMode::None {
        merged_ca.auth_mode = CloudAuthMode::AwsProfile;
    }
    if req
        .aws_profile
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        merged_ca.aws_profile = req.aws_profile;
    }
    merged_ca.aws_region = Some(region.clone());

    let workgroup = req.workgroup.or_else(|| merged_ca.athena_workgroup.clone());
    let catalog = req.catalog.or_else(|| merged_ca.athena_catalog.clone());
    let output_location = req
        .output_location
        .or_else(|| merged_ca.athena_output_location.clone());

    let cfg = ConnectionConfig {
        profile_id,
        name: format!("athena-{region}"),
        engine: EngineId::Athena,
        environment,
        read_only,
        host: req.endpoint_url.clone(),
        port: Some(443),
        database: req.database.clone(),
        username: None,
        file_path: None,
        tls_enabled: is_https,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: Some(merged_ca),
    };
    let runtime = CloudIamRuntimeOptions {
        air_gapped: effective_policy.air_gapped,
        token_cache: Some(Arc::clone(&state.cloud_tokens)),
        ..CloudIamRuntimeOptions::default()
    };
    let cancel = CancellationToken::new();
    let credentials = resolve_aws_credentials(&cfg, &cred_overlay, &runtime, &cancel)
        .await
        .map_err(redact_cairn_error)?;

    let driver = AthenaDriver::connect(AthenaConnectOptions {
        region,
        credentials,
        catalog,
        database: req.database,
        workgroup,
        output_location,
        endpoint_url: req.endpoint_url,
        read_only,
        air_gapped: effective_policy.air_gapped,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: timeout_cap,
        poll_interval: None,
    })
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_athena_impl(
    state: &AppState,
    req: ConnectAthenaRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_athena_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_oracle_driver(
    state: &AppState,
    req: ConnectOracleRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;

    let is_local = is_loopback_endpoint(&req.endpoint_url);
    let is_https = req
        .endpoint_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://");
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(&effective_policy, Some(&req.endpoint_url), "Oracle ORDS")?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Oracle,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_keychain = req.profile_id.is_some()
        && req.password.as_deref().is_none_or(str::is_empty)
        && req.bearer_token.as_deref().is_none_or(str::is_empty);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain Oracle ORDS credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = extract_endpoints_strict(&req.endpoint_url, None)?;
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Oracle,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let wants_bearer = req
        .auth_mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("bearer"))
        || req
            .bearer_token
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

    let auth = if wants_bearer {
        let token = resolve_password_pinned(
            state,
            req.profile_id,
            req.bearer_token,
            CredentialKind::ApiToken,
            keychain_allowed,
        )
        .await?
        .ok_or_else(|| {
            CairnError::auth_failed(
                "Oracle ORDS Bearer authentication requires a bearerToken (provide inline or store in OS Keychain)",
            )
        })?;
        OracleAuth::BearerToken(token)
    } else {
        let password = resolve_password_pinned(
            state,
            req.profile_id,
            req.password,
            CredentialKind::DatabasePassword,
            keychain_allowed,
        )
        .await?;
        match (
            req.username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            password,
        ) {
            (Some(user), Some(pw)) => OracleAuth::Basic {
                username: user.to_string(),
                password: pw,
            },
            _ => {
                if let Some(tok) = resolve_password_pinned(
                    state,
                    req.profile_id,
                    None,
                    CredentialKind::ApiToken,
                    keychain_allowed,
                )
                .await?
                {
                    OracleAuth::BearerToken(tok)
                } else {
                    return Err(CairnError::auth_failed(
                        "Oracle ORDS requires Basic (username + password) or OAuth2 Bearer token credentials",
                    ));
                }
            }
        }
    };

    let schema = req
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            effective_cloud_auth
                .as_ref()
                .and_then(|c| c.oracle_ords_schema.clone())
        })
        .or_else(|| {
            req.username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|u| u.to_ascii_lowercase())
        })
        .unwrap_or_else(|| "admin".to_string());

    let driver = OracleDriver::connect(OracleConnectOptions {
        base_url: req.endpoint_url,
        schema,
        auth,
        read_only,
        air_gapped: effective_policy.air_gapped,
        tls,
        spill_dir: Some(state.spill_dir.clone()),
        connect_timeout: clamp_timeout(req.connect_timeout_ms, timeout_cap),
        io_timeout: timeout_cap,
    })
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_oracle_impl(
    state: &AppState,
    req: ConnectOracleRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_oracle_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_cosmosdb_driver(
    state: &AppState,
    req: ConnectCosmosdbRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;

    let is_local = is_loopback_endpoint(&req.endpoint_url);
    let is_https = req
        .endpoint_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://");
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(
        &effective_policy,
        Some(&req.endpoint_url),
        "Azure Cosmos DB",
    )?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::CosmosDb,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let needs_keychain = req.profile_id.is_some()
        && req.master_key.as_deref().is_none_or(str::is_empty)
        && req.access_token.as_deref().is_none_or(str::is_empty)
        && req.azure_client_secret.as_deref().is_none_or(str::is_empty)
        && req
            .azure_session_token_id
            .as_deref()
            .is_none_or(str::is_empty);
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !is_https && !is_local {
            return Err(CairnError::policy_denied(
                "refusing to transmit OS Keychain Cosmos DB credentials over plaintext HTTP to a non-loopback host",
            ));
        }
        let endpoints = extract_endpoints_strict(&req.endpoint_url, None)?;
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::CosmosDb,
                target_endpoints: endpoints,
                tls_enabled: is_https,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let wants_entra = req
        .auth_mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("entra_id"))
        || req
            .azure_session_token_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || req
            .azure_client_secret
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || effective_cloud_auth.as_ref().is_some_and(|c| {
            matches!(
                c.auth_mode,
                CloudAuthMode::AzureEntraClientSecret
                    | CloudAuthMode::AzureEntraDeviceCode
                    | CloudAuthMode::AzureCli
            )
        });

    let auth = if let Some(handle) = req
        .azure_session_token_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let tok = state.resolve_azure_session_token(handle).ok_or_else(|| {
            CairnError::auth_failed(
                "Microsoft Entra ID session token has expired or is invalid; sign in again",
            )
        })?;
        CosmosDbAuth::EntraAccessToken(tok)
    } else if wants_entra {
        if let Some(tok) = req
            .access_token
            .filter(|s| !s.is_empty())
            .map(SecretString::new)
        {
            CosmosDbAuth::EntraAccessToken(tok)
        } else {
            let client_secret = resolve_password_pinned(
                state,
                req.profile_id,
                req.azure_client_secret,
                CredentialKind::AzureClientSecret,
                keychain_allowed,
            )
            .await?;
            let tenant_id = effective_cloud_auth
                .as_ref()
                .and_then(|c| c.azure_tenant_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let client_id = effective_cloud_auth
                .as_ref()
                .and_then(|c| c.azure_client_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let scope = effective_cloud_auth
                .as_ref()
                .and_then(|c| c.azure_scope.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            if let Some(secret) = client_secret {
                let tid = tenant_id.ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID client secret auth requires `cloudAuth.azure_tenant_id`",
                    )
                })?;
                let cid = client_id.ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID client secret auth requires `cloudAuth.azure_client_id`",
                    )
                })?;
                CosmosDbAuth::EntraClientCredentials {
                    tenant_id: tid,
                    client_id: cid,
                    client_secret: secret,
                    scope,
                    authority_url_override: None,
                }
            } else if let Some(refresh_token) = resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::AzureRefreshToken,
                keychain_allowed,
            )
            .await?
            {
                let tid = tenant_id.ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID refresh auth requires `cloudAuth.azure_tenant_id`",
                    )
                })?;
                let cid = client_id.ok_or_else(|| {
                    CairnError::invalid_input(
                        "Cosmos DB Entra ID refresh auth requires `cloudAuth.azure_client_id`",
                    )
                })?;
                CosmosDbAuth::EntraRefreshToken {
                    tenant_id: tid,
                    client_id: cid,
                    refresh_token,
                    scope,
                    authority_url_override: None,
                }
            } else if let Some(tok) = resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::ApiToken,
                keychain_allowed,
            )
            .await?
            {
                CosmosDbAuth::EntraAccessToken(tok)
            } else {
                return Err(CairnError::auth_failed(
                    "Cosmos DB Entra ID requires a signed-in device session, client secret, refresh token, or Bearer access token",
                ));
            }
        }
    } else {
        let key = match resolve_password_pinned(
            state,
            req.profile_id,
            req.master_key,
            CredentialKind::CosmosMasterKey,
            keychain_allowed,
        )
        .await?
        {
            Some(k) => k,
            None => resolve_password_pinned(
                state,
                req.profile_id,
                None,
                CredentialKind::DatabasePassword,
                keychain_allowed,
            )
            .await?
            .ok_or_else(|| {
                CairnError::auth_failed(
                    "Cosmos DB requires a Master Key (provide inline or store in OS Keychain) or Microsoft Entra ID authentication",
                )
            })?,
        };
        CosmosDbAuth::MasterKey(key)
    };

    let default_database = if !req.database.trim().is_empty() {
        Some(req.database.trim().to_string())
    } else {
        effective_cloud_auth
            .as_ref()
            .and_then(|c| c.cosmos_database.clone())
    };

    let driver = CosmosDbDriver::connect_with_policy(
        CosmosDbConnectOptions {
            endpoint_url: req.endpoint_url,
            default_database,
            auth,
            tunnel_local_addr: None,
            tls,
            read_only,
            air_gapped: effective_policy.air_gapped,
            connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
            io_timeout_ms: clamp_timeout_ms(None, timeout_cap),
            spill_dir: Some(state.spill_dir.clone()),
        },
        Arc::clone(&state.policy),
    )
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_cosmosdb_impl(
    state: &AppState,
    req: ConnectCosmosdbRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_cosmosdb_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

async fn build_firestore_driver(
    state: &AppState,
    req: ConnectFirestoreRequest,
    timeout_cap: Option<Duration>,
) -> CairnResult<BuiltDriver> {
    let (environment, read_only, effective_policy) =
        resolve_effective_profile_posture(state, req.profile_id, req.environment, req.read_only)
            .await?;
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let effective_cloud_auth =
        resolve_effective_cloud_auth(state, req.profile_id, req.cloud_auth).await?;

    let is_local = req
        .emulator_url
        .as_deref()
        .is_some_and(is_loopback_endpoint);
    let trusted_gcp = is_trusted_googleapis_endpoint(req.emulator_url.as_deref());
    let is_https = match req.emulator_url.as_deref().map(str::trim) {
        None | Some("") => true,
        Some(u) => u.to_ascii_lowercase().starts_with("https://"),
    };
    let tls = req.tls.unwrap_or_else(|| TlsConfig {
        enabled: is_https,
        ..TlsConfig::default()
    });

    enforce_air_gap_for_endpoint(
        &effective_policy,
        req.emulator_url.as_deref(),
        "Google Cloud Firestore",
    )?;
    enforce_and_audit_tls_policy(
        state,
        profile_id,
        environment,
        read_only,
        EngineId::Firestore,
        &effective_policy,
        tls.accept_invalid_certs,
    )
    .await?;

    let has_inline_token = req.access_token.as_deref().is_some_and(|s| !s.is_empty());
    let has_inline_sa = req
        .service_account_json
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if (has_inline_token || has_inline_sa) && !trusted_gcp && !is_local {
        return Err(CairnError::policy_denied(
            "refusing to transmit Google Cloud Firestore credentials to untrusted or plaintext endpoint",
        ));
    }

    let needs_keychain =
        req.profile_id.is_some() && !has_inline_token && !has_inline_sa && !is_local;
    let keychain_allowed = if let Some(pid) = req.profile_id.filter(|_| needs_keychain) {
        if !trusted_gcp {
            return Err(CairnError::policy_denied(
                "refusing to forward OS Keychain Firestore credentials to plaintext or non-googleapis.com endpoint",
            ));
        }
        let endpoints = match req
            .emulator_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ep) => extract_endpoints_strict(ep, None)?,
            None => Vec::new(),
        };
        verify_profile_pinning_for_keychain(
            state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Firestore,
                target_endpoints: endpoints,
                tls_enabled: true,
                tls_accept_invalid_certs: tls.accept_invalid_certs,
                tls_ca_cert_pem: tls.ca_cert_pem.as_deref(),
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await?
    } else {
        false
    };

    let auth = if is_local && !has_inline_token && !has_inline_sa {
        FirestoreAuth::Emulator
    } else if has_inline_token {
        FirestoreAuth::BearerToken(SecretString::new(req.access_token.unwrap_or_default()))
    } else if let Some(raw_sa) = req
        .service_account_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let creds = parse_gcp_adc_json(raw_sa).map_err(redact_cairn_error)?;
        FirestoreAuth::GcpAdc {
            credentials: creds,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        }
    } else if let Some(tok) = resolve_password_pinned(
        state,
        req.profile_id,
        None,
        CredentialKind::ApiToken,
        keychain_allowed,
    )
    .await?
    {
        FirestoreAuth::BearerToken(tok)
    } else if let Some(sa_secret) = resolve_password_pinned(
        state,
        req.profile_id,
        None,
        CredentialKind::GcpServiceAccountJson,
        keychain_allowed,
    )
    .await?
    {
        let creds = parse_gcp_adc_json(sa_secret.expose()).map_err(redact_cairn_error)?;
        FirestoreAuth::GcpAdc {
            credentials: creds,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        }
    } else if let Some(cloud_cred) = resolve_password_pinned(
        state,
        req.profile_id,
        None,
        CredentialKind::CloudCredential,
        keychain_allowed,
    )
    .await?
    {
        let creds = parse_gcp_adc_json(cloud_cred.expose()).map_err(redact_cairn_error)?;
        FirestoreAuth::GcpAdc {
            credentials: creds,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        }
    } else if req
        .auth_mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("gcp_adc"))
        || effective_cloud_auth
            .as_ref()
            .is_some_and(|c| c.auth_mode == CloudAuthMode::GcpAdc)
    {
        let creds = tokio::task::spawn_blocking(|| load_gcp_adc(None))
            .await
            .map_err(|e| CairnError::internal(format!("GCP ADC worker failed: {e}")))?
            .map_err(redact_cairn_error)?;
        FirestoreAuth::GcpAdc {
            credentials: creds,
            token_uri_override: None,
            scopes: vec![
                GCP_DATASTORE_SCOPE.to_string(),
                GCP_CLOUD_PLATFORM_SCOPE.to_string(),
            ],
        }
    } else {
        return Err(CairnError::auth_failed(
            "Firestore requires GCP ADC, Service Account JSON, Bearer token, or a local loopback Emulator URL",
        ));
    };

    let database_id = req
        .database_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            effective_cloud_auth
                .as_ref()
                .and_then(|c| c.firestore_database.clone())
        })
        .unwrap_or_else(|| DEFAULT_FIRESTORE_DATABASE.to_string());

    let driver = FirestoreDriver::connect_with_policy(
        FirestoreConnectOptions {
            project_id: req.project_id,
            database_id,
            endpoint_url: req.emulator_url,
            auth,
            tunnel_local_addr: None,
            tls,
            read_only,
            air_gapped: effective_policy.air_gapped,
            connect_timeout_ms: clamp_timeout_ms(req.connect_timeout_ms, timeout_cap),
            io_timeout_ms: clamp_timeout_ms(None, timeout_cap),
            spill_dir: Some(state.spill_dir.clone()),
        },
        Arc::clone(&state.policy),
    )
    .await
    .map_err(redact_cairn_error)?;

    Ok(BuiltDriver {
        driver: Arc::new(driver),
        profile_id,
        environment,
        read_only,
        tls_active: is_https,
        ssh_active: false,
    })
}

pub async fn connect_firestore_impl(
    state: &AppState,
    req: ConnectFirestoreRequest,
) -> CairnResult<ConnectResponse> {
    let built = Box::pin(build_firestore_driver(state, req, None)).await?;
    register_connection(
        state,
        built.profile_id,
        built.environment,
        built.read_only,
        built.driver,
    )
    .await
}

/// Dry-run connectivity test for ANY of the 26 supported engines inside a hard 10-second timeout.
///
/// Security & Isolation invariants (#136 §2.1):
/// - Enforces Air-Gapped / `EnterprisePolicy`, H4 Keychain host/port/TLS pinning, M5 TLS audit,
///   and L1 internal DB protection identically to `connect_*`.
/// - NEVER registers or mutates `state.connections` (active tabs remain untouched).
/// - Guarantees RAII teardown (`driver.disconnect()`) on every success/error path and returns
///   strictly `Redactor::redact`-scrubbed messages.
pub async fn test_connection_impl(
    state: &AppState,
    req: TestConnectionRequest,
) -> CairnResult<TestConnectionResponse> {
    const HARD_TIMEOUT: Duration = Duration::from_secs(10);
    let engine = req.engine_id();
    let started = Instant::now();

    let build_fut: std::pin::Pin<
        Box<dyn std::future::Future<Output = CairnResult<BuiltDriver>> + Send + '_>,
    > = match req {
        TestConnectionRequest::Sqlite(r) => Box::pin(build_sqlite_driver(state, r)),
        TestConnectionRequest::Postgres(mut r) => {
            r.engine = Some(EngineId::Postgres);
            Box::pin(build_postgres_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::CockroachDb(mut r) => {
            r.engine = Some(EngineId::CockroachDb);
            Box::pin(build_postgres_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Redshift(mut r) => {
            r.engine = Some(EngineId::Redshift);
            Box::pin(build_postgres_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Mysql(mut r) => {
            r.engine = Some(EngineId::Mysql);
            Box::pin(build_mysql_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::MariaDb(mut r) => {
            r.engine = Some(EngineId::MariaDb);
            Box::pin(build_mysql_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::TiDb(mut r) => {
            r.engine = Some(EngineId::TiDb);
            Box::pin(build_mysql_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::CloudSpanner(r) => {
            Box::pin(build_spanner_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::ClickHouse(r) => {
            Box::pin(build_clickhouse_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::BigQuery(r) => {
            Box::pin(build_bigquery_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Libsql(r) => {
            Box::pin(build_libsql_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Cassandra(r) => {
            Box::pin(build_cassandra_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::SqlServer(r) => {
            Box::pin(build_sql_server_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::DuckDb(r) => {
            Box::pin(build_duckdb_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Snowflake(r) => {
            Box::pin(build_snowflake_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Athena(r) => {
            Box::pin(build_athena_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Oracle(r) => {
            Box::pin(build_oracle_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::MongoDb(r) => {
            Box::pin(build_mongodb_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Elasticsearch(r) => {
            Box::pin(build_elasticsearch_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::DynamoDb(r) => {
            Box::pin(build_dynamodb_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::CouchDb(r) => {
            Box::pin(build_couchdb_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::CosmosDb(r) => {
            Box::pin(build_cosmosdb_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Firestore(r) => {
            Box::pin(build_firestore_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Redis(mut r) => {
            r.engine = Some(EngineId::Redis);
            Box::pin(build_redis_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Valkey(mut r) => {
            r.engine = Some(EngineId::Valkey);
            Box::pin(build_redis_driver(state, r, Some(HARD_TIMEOUT)))
        }
        TestConnectionRequest::Memcached(r) => {
            Box::pin(build_memcached_driver(state, r, Some(HARD_TIMEOUT)))
        }
    };

    let built = match tokio::time::timeout(HARD_TIMEOUT, build_fut).await {
        Ok(Ok(b)) => b,
        Ok(Err(err @ CairnError::PolicyDenied(_))) => return Err(err),
        Ok(Err(err)) => {
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(TestConnectionResponse {
                ok: false,
                latency_ms,
                server_version: None,
                engine,
                tls_active: false,
                ssh_active: false,
                message: Redactor::redact(&err.to_string()),
            });
        }
        Err(_) => {
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(TestConnectionResponse {
                ok: false,
                latency_ms,
                server_version: None,
                engine,
                tls_active: false,
                ssh_active: false,
                message: "Connection test timed out after 10 seconds".to_string(),
            });
        }
    };

    let resolved_engine = built.driver.engine_id();
    let remaining = HARD_TIMEOUT.saturating_sub(started.elapsed());
    let ctx = ExecutionContext::new(built.profile_id, built.environment, built.read_only);
    let ping_res = tokio::time::timeout(remaining, built.driver.ping(&ctx)).await;

    // Guaranteed RAII teardown before returning (never leaks sidecars/tunnels/handles).
    let _ = tokio::time::timeout(Duration::from_secs(2), built.driver.disconnect()).await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    match ping_res {
        Ok(Ok(health)) => Ok(TestConnectionResponse {
            ok: health.ok,
            latency_ms: health.latency_ms.max(latency_ms),
            server_version: health.server_version.map(|v| Redactor::redact(&v)),
            engine: resolved_engine,
            tls_active: built.tls_active,
            ssh_active: built.ssh_active,
            message: health
                .detail
                .map(|d| Redactor::redact(&d))
                .unwrap_or_else(|| "Connected successfully".to_string()),
        }),
        Ok(Err(err)) => Ok(TestConnectionResponse {
            ok: false,
            latency_ms,
            server_version: None,
            engine: resolved_engine,
            tls_active: built.tls_active,
            ssh_active: built.ssh_active,
            message: Redactor::redact(&err.to_string()),
        }),
        Err(_) => Ok(TestConnectionResponse {
            ok: false,
            latency_ms,
            server_version: None,
            engine: resolved_engine,
            tls_active: built.tls_active,
            ssh_active: built.ssh_active,
            message: "Connection test ping timed out after 10 seconds".to_string(),
        }),
    }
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
pub async fn connect_clickhouse(
    state: State<'_, AppState>,
    req: ConnectClickhouseRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_clickhouse_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_bigquery(
    state: State<'_, AppState>,
    req: ConnectBigqueryRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_bigquery_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_libsql(
    state: State<'_, AppState>,
    req: ConnectLibsqlRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_libsql_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_cassandra(
    state: State<'_, AppState>,
    req: ConnectCassandraRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_cassandra_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_sql_server(
    state: State<'_, AppState>,
    req: ConnectSqlServerRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_sql_server_impl(&state, req)
        .await
        .map_err(Into::into)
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
    settings: UpdateAppSettingsPayload,
) -> Result<(), IpcError> {
    run_store_blocking(state.store.clone(), move |store| {
        let existing = store.settings().get()?;
        let merged = AppSettings {
            air_gapped: settings.air_gapped,
            default_page_size: settings.default_page_size,
            theme: settings.theme,
            locale: settings.locale.unwrap_or(existing.locale),
            ui_zoom_percent: settings
                .ui_zoom_percent
                .map(cairn_store::clamp_ui_zoom_percent)
                .unwrap_or(existing.ui_zoom_percent),
            auto_check_updates: settings
                .auto_check_updates
                .unwrap_or(existing.auto_check_updates),
            update_channel: settings.update_channel.unwrap_or(existing.update_channel),
            update_feed_url: settings.update_feed_url.unwrap_or(existing.update_feed_url),
            skipped_update_version: settings
                .skipped_update_version
                .unwrap_or(existing.skipped_update_version),
            ai: settings.ai.unwrap_or(existing.ai),
            mcp: settings.mcp.unwrap_or(existing.mcp),
        };
        store.settings().set(&merged)
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub fn set_ui_zoom(window: tauri::WebviewWindow, zoom_percent: u16) -> Result<u16, IpcError> {
    let clamped = cairn_store::clamp_ui_zoom_percent(zoom_percent);
    let factor = f64::from(clamped) / 100.0;
    window.set_zoom(factor).map_err(|err| {
        IpcError::from(CairnError::internal(format!(
            "failed to apply UI zoom: {err}"
        )))
    })?;
    Ok(clamped)
}

#[tauri::command]
pub async fn get_effective_security_policy(
    state: State<'_, AppState>,
) -> Result<EffectiveSecurityPolicy, IpcError> {
    resolve_effective_security_policy_async(&state)
        .await
        .map_err(Into::into)
}

fn extract_configured_updater_pubkey(app: &AppHandle) -> Option<String> {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn extract_default_updater_endpoint(app: &AppHandle) -> String {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("endpoints"))
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL.to_string())
}

fn build_signed_updater(
    app: &AppHandle,
    custom_feed_url: Option<&str>,
    channel: &str,
) -> CairnResult<tauri_plugin_updater::Updater> {
    let custom_endpoints = resolve_signed_updater_endpoints(custom_feed_url, channel)?;
    if custom_endpoints.is_empty() {
        app.updater()
            .map_err(|e| CairnError::internal(format!("updater init failed: {e}")))
    } else {
        let mut parsed_urls = Vec::with_capacity(custom_endpoints.len());
        for raw in custom_endpoints {
            let parsed = Url::parse(&raw).map_err(|e| {
                CairnError::invalid_input(format!("invalid updater endpoint URL: {e}"))
            })?;
            parsed_urls.push(parsed);
        }
        let builder = app
            .updater_builder()
            .endpoints(parsed_urls)
            .map_err(|e| CairnError::invalid_input(format!("invalid updater endpoints: {e}")))?;
        builder
            .build()
            .map_err(|e| CairnError::internal(format!("updater build failed: {e}")))
    }
}

async fn resolve_settings_and_policy_async(
    state: &AppState,
) -> CairnResult<(AppSettings, EffectiveSecurityPolicy)> {
    let store = state.store.clone();
    let policy_path_override = state.enterprise_policy_path.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store.settings().get()?;
        let enterprise =
            load_effective_enterprise_policy_fail_closed(policy_path_override.as_deref());
        let effective = EffectiveSecurityPolicy::resolve(&settings, enterprise.as_ref());
        Ok((settings, effective))
    })
    .await
    .map_err(|e| CairnError::internal(format!("settings/policy worker task failed: {e}")))?
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateCheckStatus, IpcError> {
    let updater_pubkey = extract_configured_updater_pubkey(&app);
    let current_version = app.package_info().version.to_string();

    let (settings, effective) = resolve_settings_and_policy_async(&state)
        .await
        .map_err(IpcError::from)?;
    let channel =
        normalize_update_channel(&settings.update_channel).unwrap_or_else(|_| "stable".to_string());

    // Strict Policy Gate FIRST: Air-Gapped or enterprise disable -> ZERO outbound network.
    if effective.air_gapped || !effective.updater_enabled {
        let reason = if effective.air_gapped {
            "Updates blocked: Air-Gapped offline mode is active".to_string()
        } else {
            "Updates disabled by enterprise security policy".to_string()
        };
        return Ok(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version,
            latest_version: None,
            reason,
            air_gapped: effective.air_gapped,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::Disabled,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel,
            feed_url: settings
                .update_feed_url
                .unwrap_or_else(|| extract_default_updater_endpoint(&app)),
        });
    }

    // Mode 1: Signed release build with valid non-placeholder Ed25519 pubkey.
    if should_initialize_updater(&effective, updater_pubkey.as_deref()) {
        let signed_feed_url = settings
            .update_feed_url
            .clone()
            .unwrap_or_else(|| extract_default_updater_endpoint(&app));
        if !state.is_updater_registered() {
            return Ok(UpdateCheckStatus {
                allowed: false,
                update_available: false,
                current_version,
                latest_version: None,
                reason:
                    "Restart cairn to initialize the signed updater after exiting Air-Gapped mode"
                        .to_string(),
                air_gapped: false,
                managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
                require_signed_version: effective.require_signed_version,
                mode: UpdateCheckMode::SignedInApp,
                can_auto_install: false,
                release_notes: None,
                published_at: None,
                download_url: None,
                release_notes_url: None,
                checksum_sha256: None,
                channel,
                feed_url: signed_feed_url,
            });
        }

        let updater = build_signed_updater(&app, settings.update_feed_url.as_deref(), &channel)
            .map_err(IpcError::from)?;

        return match updater.check().await {
            Ok(Some(update)) => Ok(UpdateCheckStatus {
                allowed: true,
                update_available: true,
                current_version,
                latest_version: Some(update.version),
                reason: "Signed update available".to_string(),
                air_gapped: false,
                managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
                require_signed_version: effective.require_signed_version,
                mode: UpdateCheckMode::SignedInApp,
                can_auto_install: true,
                release_notes: update.body,
                published_at: update.date.map(|d| d.to_string()),
                download_url: Some(update.download_url.to_string()),
                release_notes_url: None,
                checksum_sha256: None,
                channel,
                feed_url: signed_feed_url,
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
                mode: UpdateCheckMode::SignedInApp,
                can_auto_install: false,
                release_notes: None,
                published_at: None,
                download_url: None,
                release_notes_url: None,
                checksum_sha256: None,
                channel,
                feed_url: signed_feed_url,
            }),
            Err(err) => Err(IpcError::from(CairnError::network(format!(
                "signed update check failed: {}",
                Redactor::redact(&err.to_string())
            )))),
        };
    }

    // Mode 2: Unsigned OSS build (placeholder/unset pubkey) — NEVER bypasses signature
    // verification (`can_auto_install = false`), safely notifies from HTTPS `downloads.json`.
    let manifest_url = resolve_manifest_feed_url(settings.update_feed_url.as_deref(), &channel)
        .map_err(IpcError::from)?;
    match fetch_downloads_manifest_https(&manifest_url).await {
        Ok(Some(manifest)) => Ok(parse_downloads_manifest_to_status(
            &manifest,
            &current_version,
            &channel,
            &manifest_url,
            &effective,
            std::env::consts::OS,
            std::env::consts::ARCH,
        )),
        Ok(None) => Ok(UpdateCheckStatus {
            allowed: true,
            update_available: false,
            current_version,
            latest_version: None,
            reason: "No published release manifest available at the configured feed yet"
                .to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::ManifestNotify,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel,
            feed_url: manifest_url,
        }),
        Err(err) => Ok(UpdateCheckStatus {
            allowed: true,
            update_available: false,
            current_version,
            latest_version: None,
            reason: format!(
                "Release feed currently unreachable: {}",
                Redactor::redact(&err.to_string())
            ),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::ManifestNotify,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel,
            feed_url: manifest_url,
        }),
    }
}

#[tauri::command]
pub async fn install_available_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateInstallResult, IpcError> {
    let updater_pubkey = extract_configured_updater_pubkey(&app);
    let (settings, effective) = resolve_settings_and_policy_async(&state)
        .await
        .map_err(IpcError::from)?;

    evaluate_install_update_preflight(
        &effective,
        updater_pubkey.as_deref(),
        state.is_updater_registered(),
    )
    .map_err(IpcError::from)?;

    let channel =
        normalize_update_channel(&settings.update_channel).unwrap_or_else(|_| "stable".to_string());
    let updater = build_signed_updater(&app, settings.update_feed_url.as_deref(), &channel)
        .map_err(IpcError::from)?;

    let Some(update) = updater.check().await.map_err(|err| {
        IpcError::from(CairnError::network(format!(
            "signed update check failed: {}",
            Redactor::redact(&err.to_string())
        )))
    })?
    else {
        return Err(IpcError::from(CairnError::not_found(
            "No signed update is currently available",
        )));
    };

    let target_version = update.version.clone();
    let started = Instant::now();
    let downloaded_acc = Arc::new(AtomicU64::new(0));
    let total_seen = Arc::new(AtomicU64::new(0));

    let app_chunk = app.clone();
    let dl_chunk = Arc::clone(&downloaded_acc);
    let tot_chunk = Arc::clone(&total_seen);

    let app_finish = app.clone();
    let dl_finish = Arc::clone(&downloaded_acc);
    let tot_finish = Arc::clone(&total_seen);

    update
        .download_and_install(
            move |chunk_len, content_len| {
                let added = u64::try_from(chunk_len).unwrap_or(u64::MAX);
                let downloaded = dl_chunk
                    .fetch_add(added, Ordering::Relaxed)
                    .saturating_add(added);
                if let Some(total) = content_len {
                    tot_chunk.store(total, Ordering::Relaxed);
                }
                let percent = content_len.filter(|&t| t > 0).map(|t| {
                    let pct = downloaded.saturating_mul(100) / t;
                    u8::try_from(pct.min(100)).unwrap_or(100)
                });
                let _ = app_chunk.emit(
                    "cairn://update-progress",
                    UpdateProgressEvent {
                        downloaded_bytes: downloaded,
                        total_bytes: content_len,
                        percent,
                        stage: "downloading".to_string(),
                    },
                );
            },
            move || {
                let downloaded = dl_finish.load(Ordering::Relaxed);
                let total = tot_finish.load(Ordering::Relaxed);
                let _ = app_finish.emit(
                    "cairn://update-progress",
                    UpdateProgressEvent {
                        downloaded_bytes: downloaded,
                        total_bytes: (total > 0).then_some(total),
                        percent: Some(100),
                        stage: "verifying".to_string(),
                    },
                );
            },
        )
        .await
        .map_err(|err| {
            IpcError::from(CairnError::network(format!(
                "signed update download/install failed: {}",
                Redactor::redact(&err.to_string())
            )))
        })?;

    let final_dl = downloaded_acc.load(Ordering::Relaxed);
    let final_tot = total_seen.load(Ordering::Relaxed);
    let _ = app.emit(
        "cairn://update-progress",
        UpdateProgressEvent {
            downloaded_bytes: final_dl,
            total_bytes: (final_tot > 0).then_some(final_tot),
            percent: Some(100),
            stage: "ready".to_string(),
        },
    );

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ctx = ExecutionContext::new(Uuid::nil(), EnvironmentTag::Development, false);
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            EngineId::Sqlite,
            &format!("INSTALL_SIGNED_UPDATE v{target_version}"),
            AuditOutcome::Succeeded,
            elapsed_ms,
            Some(1),
            None,
        ))
        .await;

    Ok(UpdateInstallResult {
        installed: true,
        version: target_version,
        restart_required: true,
    })
}

#[tauri::command]
pub async fn relaunch_app(app: AppHandle) {
    app.restart()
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
#[allow(clippy::too_many_arguments)]
pub async fn explain_sql(
    state: State<'_, AppState>,
    connection_id: Uuid,
    sql: String,
    analyze: Option<bool>,
    confirmed_dangerous: Option<bool>,
    request_id: Option<Uuid>,
    params: Option<HashMap<String, ParamBindValue>>,
) -> Result<ExecuteSqlResponse, IpcError> {
    explain_sql_impl(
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
pub async fn get_result_session_status(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<ProgressiveSessionStatus, IpcError> {
    get_result_session_status_impl(&state, session_id)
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

#[tauri::command]
pub async fn get_table_info(
    state: State<'_, AppState>,
    connection_id: Uuid,
    namespace: Option<String>,
    table: String,
) -> Result<TableInfoSummary, IpcError> {
    get_table_info_impl(&state, connection_id, namespace, table)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub fn get_statement_at_cursor(
    sql: String,
    byte_offset: usize,
    dialect: Option<String>,
) -> Option<StatementAtCursorResponse> {
    get_statement_at_cursor_impl(&sql, byte_offset, dialect.as_deref())
}

#[tauri::command]
pub fn build_ddl_sql(
    action: DdlAction,
    dialect: Option<String>,
) -> Result<BuildDdlSqlResponse, IpcError> {
    build_ddl_sql_impl(&action, dialect.as_deref()).map_err(Into::into)
}

#[tauri::command]
pub fn diff_table_schemas(
    source_table: TableMeta,
    target_table: TableMeta,
    dialect: Option<String>,
) -> Result<SchemaDiffResult, IpcError> {
    diff_table_schemas_impl(&source_table, &target_table, dialect.as_deref()).map_err(Into::into)
}

#[tauri::command]
pub async fn diff_schemas_ipc(
    state: State<'_, AppState>,
    request: DiffSchemasIpcRequest,
) -> Result<SchemaDiffReport, IpcError> {
    diff_schemas_ipc_impl(&state, request)
        .await
        .map_err(redact_cairn_error)
        .map_err(Into::into)
}

#[tauri::command]
pub async fn search_database_fulltext(
    state: State<'_, AppState>,
    request: DatabaseSearchRequest,
) -> Result<DatabaseSearchResponse, IpcError> {
    search_database_fulltext_impl(&state, request)
        .await
        .map_err(redact_cairn_error)
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_db_objects_ipc(
    state: State<'_, AppState>,
    request: ListDbObjectsRequest,
) -> Result<ListDbObjectsResponse, IpcError> {
    list_db_objects_ipc_impl(&state, request)
        .await
        .map_err(redact_cairn_error)
        .map_err(Into::into)
}

#[tauri::command]
pub async fn list_active_sessions_ipc(
    state: State<'_, AppState>,
    request: ListActiveSessionsRequest,
) -> Result<ListActiveSessionsResponse, IpcError> {
    list_active_sessions_ipc_impl(&state, request)
        .await
        .map_err(redact_cairn_error)
        .map_err(Into::into)
}

#[tauri::command]
pub async fn export_sql_dump_to_file(
    state: State<'_, AppState>,
    connection_id: Uuid,
    tables: Option<Vec<String>>,
    include_data: Option<bool>,
    file_name: String,
    request_id: Option<Uuid>,
) -> Result<ExportSqlDumpResponse, IpcError> {
    export_sql_dump_to_file_impl(
        &state,
        connection_id,
        tables,
        include_data,
        file_name,
        request_id,
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn export_profiles_json(
    state: State<'_, AppState>,
) -> Result<ExportProfilesJsonResponse, IpcError> {
    export_profiles_json_impl(&state).await.map_err(Into::into)
}

#[tauri::command]
pub async fn import_profiles_json(
    state: State<'_, AppState>,
    json: String,
) -> Result<ImportProfilesResult, IpcError> {
    import_profiles_json_impl(&state, json)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_elasticsearch(
    state: State<'_, AppState>,
    req: ConnectElasticsearchRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_elasticsearch_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_dynamodb(
    state: State<'_, AppState>,
    req: ConnectDynamodbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_dynamodb_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_couchdb(
    state: State<'_, AppState>,
    req: ConnectCouchdbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_couchdb_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_memcached(
    state: State<'_, AppState>,
    req: ConnectMemcachedRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_memcached_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_duckdb(
    state: State<'_, AppState>,
    req: ConnectDuckdbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_duckdb_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_snowflake(
    state: State<'_, AppState>,
    req: ConnectSnowflakeRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_snowflake_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn connect_athena(
    state: State<'_, AppState>,
    req: ConnectAthenaRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_athena_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_oracle(
    state: State<'_, AppState>,
    req: ConnectOracleRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_oracle_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_cosmosdb(
    state: State<'_, AppState>,
    req: ConnectCosmosdbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_cosmosdb_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn connect_firestore(
    state: State<'_, AppState>,
    req: ConnectFirestoreRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_firestore_impl(&state, req)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    req: TestConnectionRequest,
) -> Result<TestConnectionResponse, IpcError> {
    test_connection_impl(&state, req).await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_tx_commands_match_engine_dialects_safely() {
        let mssql = explicit_tx_commands_for_engine(EngineId::SqlServer)
            .expect("SQL Server uses explicit T-SQL transaction commands");
        assert_eq!(mssql.begin, "BEGIN TRANSACTION;");
        assert_eq!(mssql.commit, "COMMIT TRANSACTION;");
        assert_eq!(mssql.rollback, "ROLLBACK TRANSACTION;");

        for engine in [
            EngineId::Postgres,
            EngineId::CockroachDb,
            EngineId::Redshift,
            EngineId::Mysql,
            EngineId::MariaDb,
            EngineId::TiDb,
            EngineId::Sqlite,
        ] {
            let cmds = explicit_tx_commands_for_engine(engine).expect("transactional engine");
            assert_eq!(cmds.begin, "BEGIN");
            assert_eq!(cmds.commit, "COMMIT");
            assert_eq!(cmds.rollback, "ROLLBACK");
        }

        for engine in [
            EngineId::Oracle,
            EngineId::Snowflake,
            EngineId::DuckDb,
            EngineId::Athena,
            EngineId::BigQuery,
            EngineId::ClickHouse,
            EngineId::CloudSpanner,
            EngineId::Cassandra,
            EngineId::Libsql,
        ] {
            assert!(
                explicit_tx_commands_for_engine(engine).is_none(),
                "{engine:?} must not wrap multi-call import in bare BEGIN/COMMIT"
            );
        }
    }

    #[test]
    fn classify_tx_control_handles_comments_savepoints_and_dialects() {
        assert_eq!(
            classify_tx_control_statement("/* tx */ BEGIN;", SqlDialect::Postgres),
            Some(TxControlKind::Begin)
        );
        assert_eq!(
            classify_tx_control_statement(
                "-- start\nSTART TRANSACTION ISOLATION LEVEL SERIALIZABLE",
                SqlDialect::Postgres
            ),
            Some(TxControlKind::Begin)
        );
        assert_eq!(
            classify_tx_control_statement("BEGIN TRANSACTION;", SqlDialect::TSql),
            Some(TxControlKind::Begin)
        );
        assert_eq!(
            classify_tx_control_statement("COMMIT;", SqlDialect::Postgres),
            Some(TxControlKind::End)
        );
        assert_eq!(
            classify_tx_control_statement("ROLLBACK;", SqlDialect::Postgres),
            Some(TxControlKind::End)
        );
        assert_eq!(
            classify_tx_control_statement("ABORT;", SqlDialect::Postgres),
            Some(TxControlKind::End)
        );
        assert_eq!(
            classify_tx_control_statement("END WORK;", SqlDialect::Postgres),
            Some(TxControlKind::End)
        );
        assert_eq!(
            classify_tx_control_statement("ROLLBACK TO SAVEPOINT sp1;", SqlDialect::Postgres),
            None
        );
        assert_eq!(
            classify_tx_control_statement("ROLLBACK WORK TO SAVEPOINT sp1;", SqlDialect::Postgres),
            None
        );
        assert_eq!(
            classify_tx_control_statement("BEGIN NULL; END;", SqlDialect::Oracle),
            None
        );
        assert_eq!(
            classify_tx_control_statement("BEGIN ATOMIC SELECT 1; END", SqlDialect::Postgres),
            None
        );
        assert_eq!(
            classify_tx_control_statement("SELECT 1", SqlDialect::Postgres),
            None
        );
    }

    #[test]
    fn loopback_and_spanner_emulator_checks_do_not_panic_on_non_ascii_prefixes() {
        // Non-ASCII inputs where byte index 7 falls mid-character
        for non_ascii in ["日本語", "éééé", "🔑🔑", "あいうえお"] {
            assert!(!is_loopback_endpoint(non_ascii));
            assert!(!is_local_spanner_emulator(non_ascii));
        }
        assert!(is_loopback_endpoint("MOCK://local"));
        assert!(is_local_spanner_emulator("MOCK://local"));
        assert!(is_local_spanner_emulator("http://127.0.0.1:9020"));
        assert!(!is_local_spanner_emulator("https://spanner.googleapis.com"));
    }

    #[test]
    fn extract_match_snippet_handles_unicode_lowercase_expansion_without_panicking() {
        // U+0130 ('İ') expands from 1 char to 2 chars ('i' + U+0307) under to_lowercase().
        let expanded_prefix = "İ".repeat(MAX_SEARCH_PREVIEW_CHARS + 120);
        let text = format!("{expanded_prefix} TARGET_NEEDLE trailing");
        let snippet = extract_match_snippet(&text, "target_needle", false);
        assert!(
            snippet.contains("TARGET_NEEDLE"),
            "expected snippet to contain matched needle, got: {snippet}"
        );
        assert!(snippet.starts_with("..."));

        // Also test multi-byte Japanese and combining characters
        let jp = format!("{}検索キーワード{}", "あ".repeat(200), "い".repeat(200));
        let jp_snip = extract_match_snippet(&jp, "検索キーワード", false);
        assert!(jp_snip.contains("検索キーワード"));
    }
}
