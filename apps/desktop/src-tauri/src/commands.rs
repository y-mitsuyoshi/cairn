//! Tauri v2 IPC command handlers and testable service implementations.

use std::sync::Arc;
use std::time::Duration;

use cairn_core::{
    split_statements, AuditOutcome, CairnError, CairnResult, CollectionMeta, ConnectionConfig,
    CredentialKind, DataSourceDriver, DocumentOpKind, DocumentQuerySpec, EngineId, EnvironmentTag,
    ExecutionContext, ExecutionIntent, HealthStatus, KvCommandOutcome, KvScanPage, KvValueEntry,
    PolicyDecision, QueryResultMeta, RedactedAuditEvent, RelationalExecutionOutcome,
    RelationalSchema, SecretString, SqlDialect,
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
use cairn_store::{AppSettings, HostKeyCheckResult, Store, DEFAULT_SCHEMA_CACHE_TTL_SECS};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::state::{ActiveConnection, AppState};
use crate::updater::{
    default_enterprise_policy_path, load_enterprise_policy, EffectiveSecurityPolicy,
};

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

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSqliteRequest {
    /// File path to SQLite DB, or `":memory:"` / omitted for an in-memory database.
    pub file_path: Option<String>,
    pub profile_id: Option<Uuid>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteSqlResponse {
    pub request_id: Uuid,
    pub result: QueryResultMeta,
}

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRedisRequest {
    pub profile_id: Option<Uuid>,
    pub engine: Option<EngineId>,
    pub topology: RedisTopologyConfig,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentResultMeta {
    pub session_id: Uuid,
    pub total_items: u64,
    pub elapsed_ms: u64,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSpannerSidecarRequest {
    pub profile_id: Option<Uuid>,
    pub binary_path: String,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProfileRequest {
    pub profile: ConnectionConfig,
    /// Optional password stored exclusively in `CredentialProvider` (never in SQLite).
    pub password: Option<String>,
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

pub async fn connect_sqlite_impl(
    state: &AppState,
    req: ConnectSqliteRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let read_only = req.read_only.unwrap_or(false);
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
    let read_only = req.read_only.unwrap_or(false);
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
    let read_only = req.read_only.unwrap_or(false);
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

pub async fn connect_spanner_sidecar_impl(
    state: &AppState,
    req: ConnectSpannerSidecarRequest,
) -> CairnResult<ConnectResponse> {
    let settings = state.store.settings().get()?;
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let read_only = req.read_only.unwrap_or(false);
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);
    let is_emulator = req
        .emulator_host
        .as_deref()
        .is_some_and(|h| !h.trim().is_empty());

    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: std::path::PathBuf::from(&req.binary_path),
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
        settings.air_gapped,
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
    let removed = {
        let mut conns = state.connections.write().await;
        conns.remove(&connection_id)
    };
    if let Some(conn) = removed {
        conn.driver.disconnect().await?;
    }
    Ok(())
}

pub async fn introspect_schema_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<RelationalSchema> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };

    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let schema = rel.introspect_schema(&ctx).await?;
    let _ = state
        .store
        .schema_cache()
        .put(profile_id, &schema, DEFAULT_SCHEMA_CACHE_TTL_SECS);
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

pub async fn save_profile_impl(state: &AppState, req: SaveProfileRequest) -> CairnResult<()> {
    state.store.profiles().upsert(&req.profile)?;
    if let Some(pw) = req.password.filter(|s| !s.is_empty()) {
        state
            .credentials
            .store_secret(
                req.profile.profile_id,
                CredentialKind::DatabasePassword,
                SecretString::new(pw),
            )
            .await?;
    }
    Ok(())
}

pub fn list_profiles_impl(state: &AppState) -> CairnResult<Vec<ConnectionConfig>> {
    state.store.profiles().list()
}

pub async fn delete_profile_impl(state: &AppState, profile_id: Uuid) -> CairnResult<bool> {
    let _ = state
        .credentials
        .delete_secret(profile_id, CredentialKind::DatabasePassword)
        .await;
    let _ = state.store.schema_cache().invalidate(profile_id);
    state.store.profiles().delete(profile_id)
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
    let settings = state.store.settings().get()?;
    let enterprise = load_enterprise_policy(&default_enterprise_policy_path())?;
    Ok(EffectiveSecurityPolicy::resolve(
        &settings,
        enterprise.as_ref(),
    ))
}

pub async fn execute_sql_impl(
    state: &AppState,
    req: ExecuteSqlRequest,
) -> CairnResult<ExecuteSqlResponse> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&req.connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };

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
                    Some("POLICY_DENIED".to_string()),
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

    {
        let mut cancels = state.active_cancels.write().await;
        cancels.insert(request_id, cancel_token);
    }

    let mut last_meta: Option<QueryResultMeta> = None;
    let mut total_elapsed_ms: u64 = 0;

    let exec_result: CairnResult<QueryResultMeta> = async {
        for stmt in &statements {
            let outcome = rel.execute_query(&ctx, &stmt.raw_slice).await?;
            match outcome {
                RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                } => {
                    total_elapsed_ms = total_elapsed_ms.saturating_add(elapsed_ms);
                    let session_id = handle.session_id;
                    let total_rows = handle.total_rows;
                    let mut sessions = state.result_sessions.write().await;
                    sessions.insert(session_id, Arc::new(handle));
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
        last_meta.ok_or_else(|| CairnError::internal("no statement produced a result"))
    }
    .await;

    {
        let mut cancels = state.active_cancels.write().await;
        cancels.remove(&request_id);
    }

    match exec_result {
        Ok(meta) => {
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
            })
        }
        Err(err) => {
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

pub async fn cancel_query_impl(state: &AppState, request_id: Uuid) -> CairnResult<()> {
    let token = {
        let cancels = state.active_cancels.read().await;
        cancels.get(&request_id).cloned()
    };
    if let Some(tok) = token {
        tok.cancel();
    }
    Ok(())
}

pub async fn close_result_session_impl(state: &AppState, session_id: Uuid) -> CairnResult<()> {
    let mut sessions = state.result_sessions.write().await;
    sessions.remove(&session_id);
    Ok(())
}

pub async fn connect_mongodb_impl(
    state: &AppState,
    req: ConnectMongodbRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let read_only = req.read_only.unwrap_or(false);
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let driver = MongoDriver::connect(MongoConnectOptions {
        connection_uri: req.connection_uri,
        default_database: req.default_database,
        read_only,
        prefer_secondary_read: req.prefer_secondary_read.unwrap_or(false),
        default_max_time_ms: req.default_max_time_ms,
        spill_dir: Some(state.spill_dir.clone()),
    })
    .await?;

    register_connection(state, profile_id, environment, read_only, Arc::new(driver)).await
}

pub async fn list_collections_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<Vec<CollectionMeta>> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };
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
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&req.connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };
    let doc_driver = driver
        .document()
        .ok_or_else(|| CairnError::invalid_input("driver does not support document paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);

    let decision = state
        .policy
        .evaluate(&ExecutionIntent::DocumentOperation {
            context: ctx.clone(),
            engine: driver.engine_id(),
            database: req.database.clone(),
            collection: req.collection.clone(),
            operation: DocumentOpKind::Find,
            empty_filter: req.filter_json.trim().is_empty() || req.filter_json.trim() == "{}",
        })
        .await?;
    if let PolicyDecision::Deny { reason } = decision {
        return Err(CairnError::policy_denied(reason));
    }

    let outcome = doc_driver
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
        .await?;

    let session_id = outcome.handle.session_id;
    let total_items = outcome.handle.total_items;
    let mut sessions = state.ndjson_sessions.write().await;
    sessions.insert(session_id, Arc::new(outcome.handle));

    Ok(DocumentResultMeta {
        session_id,
        total_items,
        elapsed_ms: outcome.elapsed_ms,
    })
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
    let mut sessions = state.ndjson_sessions.write().await;
    sessions.remove(&session_id);
    Ok(())
}

pub async fn connect_redis_impl(
    state: &AppState,
    req: ConnectRedisRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let read_only = req.read_only.unwrap_or(false);
    let profile_id = req.profile_id.unwrap_or_else(Uuid::new_v4);

    let driver = RedisDriver::connect(RedisConnectOptions {
        engine: req.engine.unwrap_or(EngineId::Redis),
        topology: req.topology,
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
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };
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
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    kv.get_value(&ctx, &key).await
}

pub async fn execute_kv_command_impl(
    state: &AppState,
    req: ExecuteKvCommandRequest,
) -> CairnResult<KvCommandOutcome> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&req.connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };
    let kv = driver
        .key_value()
        .ok_or_else(|| CairnError::invalid_input("driver does not support key-value paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false));
    let outcome = kv.execute_command(&ctx, &req.command).await?;
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            driver.engine_id(),
            &req.command.join(" "),
            AuditOutcome::Succeeded,
            outcome.elapsed_ms,
            None,
            None,
        ))
        .await;
    Ok(outcome)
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
pub fn get_cached_schema(
    state: State<'_, AppState>,
    profile_id: Uuid,
) -> Result<Option<RelationalSchema>, IpcError> {
    get_cached_schema_impl(&state, profile_id).map_err(Into::into)
}

#[tauri::command]
pub async fn save_profile(
    state: State<'_, AppState>,
    req: SaveProfileRequest,
) -> Result<(), IpcError> {
    save_profile_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub fn list_profiles(state: State<'_, AppState>) -> Result<Vec<ConnectionConfig>, IpcError> {
    list_profiles_impl(&state).map_err(Into::into)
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
pub fn get_app_settings(state: State<'_, AppState>) -> Result<AppSettings, IpcError> {
    get_app_settings_impl(&state).map_err(Into::into)
}

#[tauri::command]
pub fn update_app_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<(), IpcError> {
    update_app_settings_impl(&state, settings).map_err(Into::into)
}

#[tauri::command]
pub fn get_effective_security_policy(
    state: State<'_, AppState>,
) -> Result<EffectiveSecurityPolicy, IpcError> {
    get_effective_security_policy_impl(&state).map_err(Into::into)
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
pub async fn connect_mongodb(
    state: State<'_, AppState>,
    req: ConnectMongodbRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_mongodb_impl(&state, req).await.map_err(Into::into)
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
pub async fn execute_kv_command(
    state: State<'_, AppState>,
    req: ExecuteKvCommandRequest,
) -> Result<KvCommandOutcome, IpcError> {
    execute_kv_command_impl(&state, req)
        .await
        .map_err(Into::into)
}
