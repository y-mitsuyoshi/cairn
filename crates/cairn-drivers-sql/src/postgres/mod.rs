//! PostgreSQL driver built on `tokio-postgres` + `tokio-postgres-rustls` (`rustls` + `ring`).
//!
//! Features:
//! - Pure Rust TLS (no OpenSSL, no `brotli`), including SNI/cert verification over SSH tunnels.
//! - Optional `russh` SSH port-forwarding tunnel.
//! - True Read-Only mode (`SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`).
//! - Native query cancellation via `tokio_postgres::CancelToken` (direct and tunneled raw cancel).
//! - Complete pure-Rust PostgreSQL binary wire decoding (`UUID`, `DATE`, `TIME`, `TIMESTAMP`,
//!   `TIMESTAMPTZ`, `NUMERIC`, `OID`, `INET`/`CIDR`, `JSONB`, and 1D/multi-D binary arrays).
//! - Streaming cursor (`query_raw`) spilling 4,096-row Arrow `RecordBatch` chunks to `0600` disk files.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float64Builder, Int32Builder, Int64Builder, StringBuilder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::driver::TableInfoSummary;
use cairn_core::explain::parse_text_explain_plan;
use cairn_core::{
    default_spill_dir, lex_sql, now_epoch_ms, parse_postgres_explain_json, split_statements,
    ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnMeta, ColumnSummary,
    ConnectionConfig, CredentialProvider, DataSourceDriver, EngineId, ExecutionContext,
    ExplainPlanResult, ForeignKeyMeta, HealthStatus, IndexMeta, Paradigm, ProgressiveArrowHandle,
    ProgressiveExecutionOutcome, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SecretString, ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry,
    SqlDialect, SqlTokenKind, StatementKind, TableMeta,
};
use futures_util::TryStreamExt;
use tokio::net::TcpStream;
use tokio::sync::{oneshot, Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::types::{Kind, Type};
use tokio_postgres::{CancelToken, Client, NoTls, Row};
use tokio_postgres_rustls::MakeRustlsConnect;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cloud_iam::{resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions};
use crate::ssh::{SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT};
use crate::tls::{build_rustls_config, ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
const STREAM_BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;
const PROGRESSIVE_SYNC_GRACE_ROWS: usize = 16_384;
const PROGRESSIVE_SYNC_GRACE_DURATION: Duration = Duration::from_millis(50);
const PROGRESSIVE_SEGMENT_ROWS: usize = 65_536;
const PROGRESSIVE_SEGMENT_MAX_BYTES: usize = 32 * 1024 * 1024;
const PROGRESSIVE_SEGMENT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

type TableKey = (String, String);
type FkGroupMap = HashMap<TableKey, BTreeMap<String, (String, Vec<String>, Vec<String>)>>;
type PgProcessRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<u64>,
    Option<String>,
);
type OpenedPgClient = (
    Arc<Client>,
    CancelToken,
    tokio::task::JoinHandle<()>,
    Option<rustls::ClientConfig>,
);

/// Raw PostgreSQL server diagnostics snapshot prior to DTO conversion.
#[derive(Debug, Clone)]
pub struct PgMetricsRaw {
    pub database: String,
    pub database_size_bytes: i64,
    pub num_backends: i64,
    pub max_connections: i64,
    pub xact_commit: i64,
    pub xact_rollback: i64,
    pub blks_hit: i64,
    pub blks_read: i64,
    pub deadlocks: i64,
}

/// PostgreSQL wire-protocol engine flavor (PostgreSQL, CockroachDB, or Amazon Redshift).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgFlavor {
    Postgres,
    CockroachDb,
    Redshift,
}

impl PgFlavor {
    pub fn engine_id(self) -> EngineId {
        match self {
            Self::Postgres => EngineId::Postgres,
            Self::CockroachDb => EngineId::CockroachDb,
            Self::Redshift => EngineId::Redshift,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::CockroachDb => "CockroachDB",
            Self::Redshift => "Amazon Redshift",
        }
    }
}

/// Detect `PgFlavor` from the requested `EngineId` and `SELECT version()` banner string.
pub fn detect_pg_flavor(requested: EngineId, server_version: &str) -> PgFlavor {
    let lower = server_version.to_ascii_lowercase();
    if requested == EngineId::CockroachDb || lower.contains("cockroachdb") {
        PgFlavor::CockroachDb
    } else if requested == EngineId::Redshift || lower.contains("redshift") {
        PgFlavor::Redshift
    } else {
        PgFlavor::Postgres
    }
}

fn quote_pg_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// SQL command applied immediately on session connect when Read-Only mode is enabled.
pub const POSTGRES_READ_ONLY_SQL: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";
/// SQL command applied when dynamically disabling Read-Only mode on a session.
pub const POSTGRES_READ_WRITE_SQL: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE";

/// Connection parameters for PostgreSQL / CockroachDB / Amazon Redshift.
#[derive(Clone)]
pub struct PostgresConnectOptions {
    pub engine: EngineId,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
}

impl fmt::Debug for PostgresConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresConnectOptions")
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

fn make_rustls_stream_connect(
    cfg: rustls::ClientConfig,
    host: &str,
) -> <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::TlsConnect {
    let mut m = MakeRustlsConnect::new(cfg);
    let Ok(tls_connect) =
        <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(&mut m, host);
    tls_connect
}

struct PgConnState {
    client: Arc<Client>,
    cancel_token: CancelToken,
    conn_task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for PgConnState {
    fn drop(&mut self) {
        if let Some(task) = self.conn_task.take() {
            task.abort();
        }
    }
}

struct ConnTaskAbortGuard(Option<tokio::task::JoinHandle<()>>);

impl Drop for ConnTaskAbortGuard {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

fn ensure_pg_read_only_safe(sql: &str) -> CairnResult<()> {
    let stmts = split_statements(sql, SqlDialect::Postgres);
    if stmts.iter().any(|s| s.kind != StatementKind::Read) {
        return Err(CairnError::read_only_violation(
            "PostgreSQL Read-Only mode blocks write, DDL, session-mutating, and transaction-control statements",
        ));
    }
    Ok(())
}

async fn open_pg_client(
    opts: &PostgresConnectOptions,
    tunnel_local_addr: Option<SocketAddr>,
    read_only: bool,
) -> CairnResult<OpenedPgClient> {
    let dial_host = crate::strip_ipv6_brackets(&opts.host);
    let tls_hostname = dial_host.to_string();
    let host_display = crate::format_host_port(&opts.host, opts.port);
    let connect_timeout = opts
        .connect_timeout
        .filter(|d| !d.is_zero())
        .unwrap_or(DEFAULT_CONNECT_TIMEOUT);

    let mut pg_cfg = tokio_postgres::Config::new();
    pg_cfg.host(dial_host);
    pg_cfg.port(opts.port);
    pg_cfg.dbname(&opts.database);
    pg_cfg.user(&opts.username);
    if let Some(pw) = &opts.password {
        pg_cfg.password(pw.expose());
    }
    pg_cfg.application_name("cairn");
    pg_cfg.connect_timeout(connect_timeout);

    let connect_fut = async {
        let (client, conn_task, tls_for_cancel) = if let Some(local_addr) = tunnel_local_addr {
            let tcp = TcpStream::connect(local_addr).await.map_err(|e| {
                CairnError::network(format!(
                    "failed to connect to SSH tunnel loopback {local_addr}: {e}"
                ))
            })?;
            if opts.tls.enabled {
                let rustls_cfg = build_rustls_config(&opts.tls)?;
                let tls_connect = make_rustls_stream_connect(rustls_cfg.clone(), &tls_hostname);
                let (client, connection) = pg_cfg
                    .connect_raw(tcp, tls_connect)
                    .await
                    .map_err(map_pg_error)?;
                let task = tokio::spawn(async move {
                    let _ = connection.await;
                });
                (client, task, Some(rustls_cfg))
            } else {
                let (client, connection) =
                    pg_cfg.connect_raw(tcp, NoTls).await.map_err(map_pg_error)?;
                let task = tokio::spawn(async move {
                    let _ = connection.await;
                });
                (client, task, None)
            }
        } else if opts.tls.enabled {
            let rustls_cfg = build_rustls_config(&opts.tls)?;
            let tls_connector = MakeRustlsConnect::new(rustls_cfg.clone());
            let (client, connection) = pg_cfg.connect(tls_connector).await.map_err(map_pg_error)?;
            let task = tokio::spawn(async move {
                let _ = connection.await;
            });
            (client, task, Some(rustls_cfg))
        } else {
            let (client, connection) = pg_cfg.connect(NoTls).await.map_err(map_pg_error)?;
            let task = tokio::spawn(async move {
                let _ = connection.await;
            });
            (client, task, None)
        };

        let mut task_guard = ConnTaskAbortGuard(Some(conn_task));
        if read_only {
            client
                .batch_execute(POSTGRES_READ_ONLY_SQL)
                .await
                .map_err(map_pg_error)?;
        }

        let cancel_token = client.cancel_token();
        let live_task = task_guard
            .0
            .take()
            .ok_or_else(|| CairnError::internal("PostgreSQL connection task missing"))?;
        Ok((Arc::new(client), cancel_token, live_task, tls_for_cancel))
    };

    tokio::time::timeout(connect_timeout, connect_fut)
        .await
        .map_err(|_| {
            CairnError::timeout(format!(
                "PostgreSQL connection to {host_display} timed out after {}s",
                connect_timeout.as_secs()
            ))
        })?
}

fn update_tx_state_from_sql(in_tx: &AtomicBool, sql: &str) {
    let mut state = in_tx.load(Ordering::SeqCst);
    for stmt in split_statements(sql, SqlDialect::Postgres) {
        let tokens = lex_sql(&stmt.raw_slice, SqlDialect::Postgres);
        let words: Vec<String> = tokens
            .iter()
            .filter(|t| t.kind == SqlTokenKind::Word)
            .map(|t| stmt.raw_slice[t.start..t.end].to_ascii_uppercase())
            .collect();
        let Some(first) = words.first().map(String::as_str) else {
            continue;
        };

        let has_and_chain = words.windows(2).any(|w| w[0] == "AND" && w[1] == "CHAIN");

        match first {
            // `BEGIN ATOMIC ...` starts a SQL-standard function body, not a transaction.
            "BEGIN" if words.get(1).map(String::as_str) != Some("ATOMIC") => {
                state = true;
            }
            "START" if words.get(1).map(String::as_str) == Some("TRANSACTION") => {
                state = true;
            }
            "COMMIT" | "END" => {
                // `COMMIT AND CHAIN` / `END AND CHAIN` immediately starts a new transaction;
                // `COMMIT AND NO CHAIN` or plain `COMMIT` closes the transaction.
                state = has_and_chain;
            }
            "ROLLBACK" | "ABORT" => {
                // `ROLLBACK [WORK | TRANSACTION] TO [SAVEPOINT] <name>` rolls back only to a
                // savepoint and keeps the outer transaction open (even across newlines/comments).
                let is_savepoint = first == "ROLLBACK"
                    && (words.get(1).map(String::as_str) == Some("TO")
                        || (matches!(
                            words.get(1).map(String::as_str),
                            Some("WORK" | "TRANSACTION")
                        ) && words.get(2).map(String::as_str) == Some("TO")));
                if !is_savepoint {
                    state = has_and_chain;
                }
            }
            "PREPARE" if words.get(1).map(String::as_str) == Some("TRANSACTION") => {
                state = false;
            }
            _ => {}
        }
    }
    in_tx.store(state, Ordering::SeqCst);
}

/// Pure-Rust async PostgreSQL / CockroachDB / Amazon Redshift driver with transparent
/// reconnect and SSH tunnel persistence.
pub struct PostgresDriver {
    flavor: PgFlavor,
    conn_state: AsyncRwLock<PgConnState>,
    opts: AsyncRwLock<PostgresConnectOptions>,
    tls_for_cancel: Option<rustls::ClientConfig>,
    tls_hostname: String,
    tunnel_local_addr: Option<SocketAddr>,
    active_requests: Arc<Mutex<HashMap<Uuid, CancelToken>>>,
    active_stream: Arc<Mutex<Option<Arc<ProgressiveArrowHandle>>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    in_transaction: AtomicBool,
}

impl PostgresDriver {
    /// Connect to PostgreSQL, CockroachDB, or Amazon Redshift directly or via an active `SshTunnelHandle`.
    ///
    /// When connecting over an SSH tunnel with TLS enabled, TCP connects to the loopback
    /// tunnel endpoint while `rustls` validates SNI and server certificates against `opts.host`.
    pub async fn connect(
        opts: PostgresConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let tunnel_local_addr = tunnel.as_ref().map(SshTunnelHandle::local_addr);
        let tls_hostname = crate::strip_ipv6_brackets(&opts.host).to_string();
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);
        let initial_ro = opts.read_only;
        let connect_timeout = opts
            .connect_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT);

        let (client, cancel_token, conn_task, tls_for_cancel) =
            open_pg_client(&opts, tunnel_local_addr, initial_ro).await?;

        let version_banner: String =
            match tokio::time::timeout(connect_timeout, client.query_one("SELECT version()", &[]))
                .await
            {
                Ok(Ok(row)) => row.try_get::<_, String>(0).unwrap_or_default(),
                _ => String::new(),
            };
        let flavor = detect_pg_flavor(opts.engine, &version_banner);

        Ok(Self {
            flavor,
            conn_state: AsyncRwLock::new(PgConnState {
                client,
                cancel_token,
                conn_task: Some(conn_task),
            }),
            opts: AsyncRwLock::new(opts),
            tls_for_cancel,
            tls_hostname,
            tunnel_local_addr,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            active_stream: Arc::new(Mutex::new(None)),
            tunnel: AsyncMutex::new(tunnel),
            spill_dir,
            read_only: Arc::new(AtomicBool::new(initial_ro)),
            in_transaction: AtomicBool::new(false),
        })
    }

    /// Resolve Cloud IAM credentials (`AwsRdsIam`, `GcpCloudSqlIam`, `AzureEntra*`) into `opts`
    /// and connect to PostgreSQL, CockroachDB, or Amazon Redshift.
    pub async fn connect_with_cloud_iam(
        mut opts: PostgresConnectOptions,
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        tunnel: Option<SshTunnelHandle>,
        cancel: &CancellationToken,
    ) -> CairnResult<Self> {
        let _ = opts.apply_cloud_iam(config, creds, runtime, cancel).await?;
        Self::connect(opts, tunnel).await
    }

    pub fn flavor(&self) -> PgFlavor {
        self.flavor
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    async fn stop_active_stream(&self) {
        let prev = self.active_stream.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = prev {
            handle.cancel();
            let _ = handle.wait_stopped(Duration::from_secs(5)).await;
        }
    }

    /// Obtain a live `Client` and `CancelToken`, transparently reconnecting on the same
    /// SSH tunnel / TLS configuration if the connection dropped outside an active transaction.
    async fn ensure_client(&self) -> CairnResult<(Arc<Client>, CancelToken)> {
        {
            let guard = self.conn_state.read().await;
            if !guard.client.is_closed() {
                return Ok((Arc::clone(&guard.client), guard.cancel_token.clone()));
            }
        }

        if self.in_transaction.swap(false, Ordering::SeqCst) {
            return Err(CairnError::network(
                "PostgreSQL connection closed during an active transaction; transaction was rolled back — retry to reconnect",
            ));
        }

        let mut state = self.conn_state.write().await;
        if !state.client.is_closed() {
            return Ok((Arc::clone(&state.client), state.cancel_token.clone()));
        }

        let current_opts = self.opts.read().await.clone();
        let (client, cancel_token, conn_task, _tls) =
            open_pg_client(&current_opts, self.tunnel_local_addr, self.is_read_only()).await?;

        if let Some(old_task) = state.conn_task.replace(conn_task) {
            old_task.abort();
        }
        state.client = Arc::clone(&client);
        state.cancel_token = cancel_token.clone();

        Ok((client, cancel_token))
    }

    async fn send_cancel(
        cancel_token: CancelToken,
        tls_cfg: Option<rustls::ClientConfig>,
        tls_hostname: String,
        tunnel_local_addr: Option<SocketAddr>,
    ) {
        let cancel_fut = async move {
            if let Some(addr) = tunnel_local_addr {
                if let Ok(tcp) = TcpStream::connect(addr).await {
                    if let Some(cfg) = tls_cfg {
                        let tls_connect = make_rustls_stream_connect(cfg, &tls_hostname);
                        let _ = cancel_token.cancel_query_raw(tcp, tls_connect).await;
                    } else {
                        let _ = cancel_token.cancel_query_raw(tcp, NoTls).await;
                    }
                }
            } else if let Some(cfg) = tls_cfg {
                let _ = cancel_token.cancel_query(MakeRustlsConnect::new(cfg)).await;
            } else {
                let _ = cancel_token.cancel_query(NoTls).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), cancel_fut).await;
    }

    /// Dynamically apply PostgreSQL session read-only / read-write transaction characteristics.
    pub async fn apply_read_only(&self, read_only: bool) -> CairnResult<()> {
        let (client, _) = self.ensure_client().await?;
        let sql = if read_only {
            POSTGRES_READ_ONLY_SQL
        } else {
            POSTGRES_READ_WRITE_SQL
        };
        client.batch_execute(sql).await.map_err(map_pg_error)?;
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    /// List non-template databases visible on the server (flavor-aware for CockroachDB).
    pub async fn list_databases_impl(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let (client, _) = self.ensure_client().await?;
        if self.flavor == PgFlavor::CockroachDb {
            let rows = client
                .query("SHOW DATABASES", &[])
                .await
                .map_err(map_pg_error)?;
            let mut names = Vec::with_capacity(rows.len());
            for row in rows {
                if let Ok(name) = row.try_get::<_, String>(0) {
                    if name != "system" {
                        names.push(name);
                    }
                }
            }
            names.sort();
            return Ok(names);
        }
        let rows = client
            .query(
                "SELECT datname FROM pg_database WHERE datistemplate = false ORDER BY datname",
                &[],
            )
            .await
            .map_err(map_pg_error)?;
        let mut names = Vec::with_capacity(rows.len());
        for row in rows {
            names.push(row.try_get::<_, String>(0).map_err(map_pg_error)?);
        }
        Ok(names)
    }

    /// Switch PostgreSQL database by reconnecting on the same SSH tunnel & TLS config with
    /// the target `dbname`, re-applying the current Read-Only session state.
    pub async fn switch_database_impl(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "PostgreSQL database name cannot be empty",
            ));
        }

        let mut opts_guard = self.opts.write().await;
        let mut new_opts = opts_guard.clone();
        new_opts.database = trimmed.to_string();

        let (client, cancel_token, conn_task, _tls) =
            open_pg_client(&new_opts, self.tunnel_local_addr, self.is_read_only()).await?;

        let mut state = self.conn_state.write().await;
        if let Some(old_task) = state.conn_task.replace(conn_task) {
            old_task.abort();
        }
        state.client = client;
        state.cancel_token = cancel_token;
        *opts_guard = new_opts;
        self.in_transaction.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Inspect active server queries (flavor-aware across PostgreSQL, CockroachDB, Redshift).
    pub async fn fetch_processes_raw(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<Vec<PgProcessRow>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let (client, _) = self.ensure_client().await?;
        if self.flavor == PgFlavor::CockroachDb {
            let rows = client
                .query(
                    "SELECT query_id::text, COALESCE(user_name, ''), COALESCE(node_id::text, ''), \
                            '', 'query', COALESCE(phase, 'running'), 0::bigint, COALESCE(query, '') \
                     FROM [SHOW CLUSTER QUERIES] \
                     LIMIT 200",
                    &[],
                )
                .await
                .map_err(map_pg_error)?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let qid: String = row.try_get(0).unwrap_or_default();
                let user_s: String = row.try_get(1).unwrap_or_default();
                let node_s: String = row.try_get(2).unwrap_or_default();
                let state_s: String = row.try_get(5).unwrap_or_default();
                let query_s: String = row.try_get(7).unwrap_or_default();
                out.push((
                    qid,
                    (!user_s.is_empty()).then_some(user_s),
                    (!node_s.is_empty()).then(|| format!("node-{node_s}")),
                    None,
                    Some("query".to_string()),
                    (!state_s.is_empty()).then_some(state_s),
                    None,
                    (!query_s.is_empty()).then(|| cairn_core::Redactor::redact(&query_s)),
                ));
            }
            return Ok(out);
        }
        if self.flavor == PgFlavor::Redshift {
            let rows = client
                .query(
                    "SELECT i.pid::text, COALESCE(u.usename, i.userid::text), '', '', 'query', \
                            CASE WHEN i.suspended = 1 THEN 'suspended' ELSE 'running' END, \
                            COALESCE(DATEDIFF(millisecond, i.starttime, GETDATE())::bigint, 0), \
                            COALESCE(i.text, '') \
                     FROM stv_inflight i \
                     LEFT JOIN pg_user u ON u.usesysid = i.userid \
                     ORDER BY i.starttime ASC \
                     LIMIT 200",
                    &[],
                )
                .await
                .map_err(map_pg_error)?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let pid: String = row.try_get(0).unwrap_or_default();
                let user_s: String = row.try_get(1).unwrap_or_default();
                let state_s: String = row.try_get(5).unwrap_or_else(|_| "running".to_string());
                let dur_i64: i64 = row.try_get(6).unwrap_or(0);
                let query_s: String = row.try_get(7).unwrap_or_default();
                out.push((
                    pid,
                    (!user_s.is_empty()).then_some(user_s),
                    None,
                    None,
                    Some("query".to_string()),
                    Some(state_s),
                    u64::try_from(dur_i64).ok(),
                    (!query_s.is_empty()).then(|| cairn_core::Redactor::redact(&query_s)),
                ));
            }
            return Ok(out);
        }
        let rows = client
            .query(
                "SELECT pid::text, \
                        COALESCE(usename, ''), \
                        COALESCE(client_addr::text, ''), \
                        COALESCE(datname, ''), \
                        COALESCE(backend_type, ''), \
                        COALESCE(state, ''), \
                        COALESCE((EXTRACT(EPOCH FROM (clock_timestamp() - COALESCE(query_start, state_change))) * 1000)::bigint, 0), \
                        COALESCE(query, '') \
                 FROM pg_stat_activity \
                 WHERE pid <> pg_backend_pid() \
                 ORDER BY query_start ASC NULLS LAST \
                 LIMIT 200",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let pid: String = row.try_get(0).map_err(map_pg_error)?;
            let user_s: String = row.try_get(1).map_err(map_pg_error)?;
            let host_s: String = row.try_get(2).map_err(map_pg_error)?;
            let db_s: String = row.try_get(3).map_err(map_pg_error)?;
            let cmd_s: String = row.try_get(4).map_err(map_pg_error)?;
            let state_s: String = row.try_get(5).map_err(map_pg_error)?;
            let dur_i64: i64 = row.try_get(6).map_err(map_pg_error)?;
            let query_s: String = row.try_get(7).map_err(map_pg_error)?;

            out.push((
                pid,
                (!user_s.is_empty()).then_some(user_s),
                (!host_s.is_empty()).then_some(host_s),
                (!db_s.is_empty()).then_some(db_s),
                (!cmd_s.is_empty()).then_some(cmd_s),
                (!state_s.is_empty()).then_some(state_s),
                u64::try_from(dur_i64).ok(),
                (!query_s.is_empty()).then(|| cairn_core::Redactor::redact(&query_s)),
            ));
        }
        Ok(out)
    }

    /// Cancel an active server query safely (PG `pg_cancel_backend`, CRDB `CANCEL QUERY`, Redshift `CANCEL`).
    pub async fn kill_process_impl(
        &self,
        ctx: &ExecutionContext,
        process_id: &str,
    ) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            return Err(CairnError::read_only_violation(format!(
                "{} query cancellation is blocked in read-only mode",
                self.flavor.display_name()
            )));
        }
        let (client, _) = self.ensure_client().await?;
        match self.flavor {
            PgFlavor::CockroachDb => {
                let qid = process_id.trim();
                if qid.is_empty()
                    || qid.len() > 128
                    || !qid
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return Err(CairnError::invalid_input(format!(
                        "invalid CockroachDB query id `{process_id}`"
                    )));
                }
                client
                    .batch_execute(&format!("CANCEL QUERY '{qid}'"))
                    .await
                    .map_err(map_pg_error)?;
                Ok(true)
            }
            PgFlavor::Redshift => {
                let pid = process_id.trim().parse::<i32>().map_err(|_| {
                    CairnError::invalid_input(format!(
                        "invalid Redshift process pid `{process_id}`"
                    ))
                })?;
                client
                    .batch_execute(&format!("CANCEL {pid}"))
                    .await
                    .map_err(map_pg_error)?;
                Ok(true)
            }
            PgFlavor::Postgres => {
                let pid = process_id.trim().parse::<i32>().map_err(|_| {
                    CairnError::invalid_input(format!(
                        "invalid PostgreSQL backend pid `{process_id}`"
                    ))
                })?;
                let row = client
                    .query_one("SELECT pg_cancel_backend($1)", &[&pid])
                    .await
                    .map_err(map_pg_error)?;
                let cancelled: bool = row.try_get(0).unwrap_or(false);
                Ok(cancelled)
            }
        }
    }

    /// Collect live PostgreSQL database size, connections, transactions, and cache hit ratio.
    pub async fn fetch_pg_metrics_raw(&self, ctx: &ExecutionContext) -> CairnResult<PgMetricsRaw> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let (client, _) = self.ensure_client().await?;
        let row = client
            .query_one(
                "SELECT current_database(), \
                        pg_database_size(current_database()), \
                        COALESCE(d.numbackends::bigint, 0), \
                        COALESCE(current_setting('max_connections')::bigint, 0), \
                        COALESCE(d.xact_commit, 0), \
                        COALESCE(d.xact_rollback, 0), \
                        COALESCE(d.blks_hit, 0), \
                        COALESCE(d.blks_read, 0), \
                        COALESCE(d.deadlocks, 0) \
                 FROM pg_stat_database d \
                 WHERE d.datname = current_database()",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        Ok(PgMetricsRaw {
            database: row.try_get(0).map_err(map_pg_error)?,
            database_size_bytes: row.try_get(1).map_err(map_pg_error)?,
            num_backends: row.try_get(2).map_err(map_pg_error)?,
            max_connections: row.try_get(3).map_err(map_pg_error)?,
            xact_commit: row.try_get(4).map_err(map_pg_error)?,
            xact_rollback: row.try_get(5).map_err(map_pg_error)?,
            blks_hit: row.try_get(6).map_err(map_pg_error)?,
            blks_read: row.try_get(7).map_err(map_pg_error)?,
            deadlocks: row.try_get(8).map_err(map_pg_error)?,
        })
    }

    /// Execute `EXPLAIN (FORMAT JSON)` or `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` and return
    /// the raw JSON plan text.
    pub async fn fetch_explain_json_raw(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        analyze: bool,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let cleaned = crate::strip_leading_explain_prefix(sql);
        if analyze && (self.is_read_only() || ctx.read_only) {
            ensure_pg_read_only_safe(cleaned)?;
        }
        let explain_sql = if analyze {
            format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {cleaned}")
        } else {
            format!("EXPLAIN (FORMAT JSON) {cleaned}")
        };
        let (client, _) = self.ensure_client().await?;
        let rows = client
            .query(&explain_sql, &[])
            .await
            .map_err(map_pg_error)?;
        let mut chunks = Vec::with_capacity(rows.len());
        for row in rows {
            let cell: RawTextCell = row.try_get(0).map_err(map_pg_error)?;
            chunks.push(cell.0);
        }
        Ok(chunks.join("\n"))
    }

    /// Reconstruct DDL for a PostgreSQL, CockroachDB, or Amazon Redshift table/view.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let (client, _) = self.ensure_client().await?;
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("public");
        let qualified = format!("{}.{}", quote_pg_ident(schema_name), quote_pg_ident(table));

        if self.flavor == PgFlavor::CockroachDb {
            let row = client
                .query_opt(&format!("SHOW CREATE TABLE {qualified}"), &[])
                .await
                .map_err(map_pg_error)?;
            let Some(r) = row else {
                return Err(CairnError::not_found(format!(
                    "CockroachDB relation `{schema_name}.{table}` not found"
                )));
            };
            let ddl: String = r.try_get(1).map_err(map_pg_error)?;
            return Ok(ddl);
        }

        if self.flavor == PgFlavor::Redshift {
            let row = client
                .query_opt(&format!("SHOW TABLE {qualified}"), &[])
                .await
                .map_err(map_pg_error)?;
            if let Some(r) = row {
                if let Ok(ddl) = r.try_get::<_, String>(0) {
                    return Ok(ddl);
                }
            }
            return Err(CairnError::not_found(format!(
                "Redshift relation `{schema_name}.{table}` not found"
            )));
        }

        let rel_row = client
            .query_opt(
                "SELECT c.relkind::text, \
                        CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid, true) ELSE NULL END \
                 FROM pg_class c \
                 JOIN pg_namespace ns ON ns.oid = c.relnamespace \
                 WHERE ns.nspname = $1 AND c.relname = $2 \
                 LIMIT 1",
                &[&schema_name, &table],
            )
            .await
            .map_err(map_pg_error)?;

        let Some(row) = rel_row else {
            return Err(CairnError::not_found(format!(
                "PostgreSQL relation `{schema_name}.{table}` not found"
            )));
        };

        let relkind: String = row.try_get(0).map_err(map_pg_error)?;
        let viewdef: Option<String> = row.try_get(1).map_err(map_pg_error)?;

        if relkind == "v" {
            let def = viewdef.unwrap_or_default();
            return Ok(format!("CREATE VIEW {qualified} AS\n{def}"));
        }
        if relkind == "m" {
            let def = viewdef.unwrap_or_default();
            return Ok(format!("CREATE MATERIALIZED VIEW {qualified} AS\n{def}"));
        }

        let col_rows = client
            .query(
                "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod), \
                        a.attnotnull, pg_get_expr(d.adbin, d.adrelid) \
                 FROM pg_attribute a \
                 JOIN pg_class c ON c.oid = a.attrelid \
                 JOIN pg_namespace ns ON ns.oid = c.relnamespace \
                 LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                 WHERE ns.nspname = $1 AND c.relname = $2 \
                   AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY a.attnum",
                &[&schema_name, &table],
            )
            .await
            .map_err(map_pg_error)?;

        let con_rows = client
            .query(
                "SELECT c.conname, pg_get_constraintdef(c.oid, true) \
                 FROM pg_constraint c \
                 JOIN pg_class t ON t.oid = c.conrelid \
                 JOIN pg_namespace ns ON ns.oid = t.relnamespace \
                 WHERE ns.nspname = $1 AND t.relname = $2 \
                 ORDER BY c.contype, c.conname",
                &[&schema_name, &table],
            )
            .await
            .map_err(map_pg_error)?;

        let idx_rows = client
            .query(
                "SELECT pg_get_indexdef(ix.indexrelid) \
                 FROM pg_index ix \
                 JOIN pg_class t ON t.oid = ix.indrelid \
                 JOIN pg_namespace ns ON ns.oid = t.relnamespace \
                 WHERE ns.nspname = $1 AND t.relname = $2 AND NOT ix.indisprimary \
                 ORDER BY ix.indexrelid",
                &[&schema_name, &table],
            )
            .await
            .map_err(map_pg_error)?;

        let mut defs: Vec<String> = Vec::with_capacity(col_rows.len() + con_rows.len());
        for r in col_rows {
            let col_name: String = r.try_get(0).map_err(map_pg_error)?;
            let col_type: String = r.try_get(1).map_err(map_pg_error)?;
            let not_null: bool = r.try_get(2).map_err(map_pg_error)?;
            let default_expr: Option<String> = r.try_get(3).map_err(map_pg_error)?;

            let mut line = format!("    \"{}\" {col_type}", col_name.replace('"', "\"\""));
            if let Some(def) = default_expr {
                let _ = write!(&mut line, " DEFAULT {def}");
            }
            if not_null {
                line.push_str(" NOT NULL");
            }
            defs.push(line);
        }

        for r in con_rows {
            let con_name: String = r.try_get(0).map_err(map_pg_error)?;
            let con_def: String = r.try_get(1).map_err(map_pg_error)?;
            defs.push(format!(
                "    CONSTRAINT \"{}\" {con_def}",
                con_name.replace('"', "\"\"")
            ));
        }

        let mut out = format!("CREATE TABLE {qualified} (\n{}\n);", defs.join(",\n"));
        for r in idx_rows {
            let idx_def: String = r.try_get(0).map_err(map_pg_error)?;
            let _ = write!(&mut out, "\n{idx_def};");
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgArrowKind {
    Bool,
    Int32,
    Int64,
    Float64,
    Binary,
    Utf8,
}

impl PgArrowKind {
    pub fn from_pg_type(ty: &Type) -> Self {
        match *ty {
            Type::BOOL => Self::Bool,
            Type::INT2 | Type::INT4 => Self::Int32,
            Type::INT8 => Self::Int64,
            Type::FLOAT4 | Type::FLOAT8 => Self::Float64,
            Type::BYTEA => Self::Binary,
            // NUMERIC, JSON, JSONB, UUID, DATE, TIME, TIMESTAMPTZ, INET, arrays, TEXT, etc. -> lossless UTF-8
            _ => Self::Utf8,
        }
    }

    pub fn arrow_type(self) -> DataType {
        match self {
            Self::Bool => DataType::Boolean,
            Self::Int32 => DataType::Int32,
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

/// Convert UNIX epoch days to civil Gregorian `(year, month, day)` using Hinnant's algorithm.
fn civil_from_unix_days(unix_days: i64) -> (i64, u32, u32) {
    let z = unix_days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn format_pg_date_days(pg_days: i32) -> String {
    if pg_days == i32::MAX {
        return "infinity".to_string();
    }
    if pg_days == i32::MIN {
        return "-infinity".to_string();
    }
    // PostgreSQL epoch 2000-01-01 is 10,957 days after UNIX epoch 1970-01-01.
    let (y, m, d) = civil_from_unix_days(i64::from(pg_days) + 10_957);
    if y <= 0 {
        format!("{:04}-{m:02}-{d:02} BC", 1 - y)
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

fn format_time_us(us_of_day: i64) -> String {
    let total_secs = us_of_day / 1_000_000;
    let rem_us = (us_of_day % 1_000_000).unsigned_abs();
    let hh = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    if rem_us == 0 {
        format!("{hh:02}:{mm:02}:{ss:02}")
    } else {
        let frac = format!("{rem_us:06}");
        let trimmed = frac.trim_end_matches('0');
        format!("{hh:02}:{mm:02}:{ss:02}.{trimmed}")
    }
}

fn format_pg_timestamp_us(pg_us: i64, with_tz: bool) -> String {
    if pg_us == i64::MAX {
        return "infinity".to_string();
    }
    if pg_us == i64::MIN {
        return "-infinity".to_string();
    }
    const US_PER_DAY: i64 = 86_400_000_000;
    let pg_days = pg_us.div_euclid(US_PER_DAY);
    let us_of_day = pg_us.rem_euclid(US_PER_DAY);
    let (y, m, d) = civil_from_unix_days(pg_days + 10_957);
    let time_part = format_time_us(us_of_day);
    let tz_suffix = if with_tz { "Z" } else { "" };
    if y <= 0 {
        format!("{:04}-{m:02}-{d:02}T{time_part}{tz_suffix} BC", 1 - y)
    } else {
        format!("{y:04}-{m:02}-{d:02}T{time_part}{tz_suffix}")
    }
}

fn decode_pg_numeric(raw: &[u8]) -> Result<String, String> {
    if raw.len() < 8 {
        return Err(format!(
            "truncated PG numeric payload ({} bytes)",
            raw.len()
        ));
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]);
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let dscale = u16::from_be_bytes([raw[6], raw[7]]) as usize;

    match sign {
        0xC000 => return Ok("NaN".to_string()),
        0xD000 => return Ok("Infinity".to_string()),
        0xF000 => return Ok("-Infinity".to_string()),
        0x0000 | 0x4000 => {}
        other => return Err(format!("unknown PG numeric sign flag: 0x{other:04x}")),
    }

    let expected_len = 8usize
        .checked_add(ndigits.saturating_mul(2))
        .ok_or_else(|| "PG numeric digit count overflow".to_string())?;
    if raw.len() != expected_len {
        return Err(format!(
            "PG numeric byte length mismatch: expected {expected_len}, got {}",
            raw.len()
        ));
    }
    if weight > 10_000 || dscale > 20_000 {
        return Err("PG numeric weight/scale exceeds safe display bounds".to_string());
    }

    let mut digits = Vec::with_capacity(ndigits);
    for i in 0..ndigits {
        let base = 8 + i * 2;
        let d = u16::from_be_bytes([raw[base], raw[base + 1]]);
        if d >= 10_000 {
            return Err(format!("invalid PG numeric base-10000 digit: {d}"));
        }
        digits.push(d);
    }

    let mut out = String::new();
    if sign == 0x4000 && !digits.is_empty() {
        out.push('-');
    }

    if digits.is_empty() || weight < 0 {
        out.push('0');
    } else {
        let weight_u = weight as usize;
        let _ = write!(&mut out, "{}", digits[0]);
        for idx in 1..=weight_u {
            if let Some(&d) = digits.get(idx) {
                let _ = write!(&mut out, "{d:04}");
            } else {
                out.push_str("0000");
            }
        }
    }

    if dscale > 0 {
        out.push('.');
        let mut remaining = dscale;
        let mut frac_group: i32 = 0;
        while remaining > 0 {
            let digit_idx = i32::from(weight) + 1 + frac_group;
            let d = if digit_idx >= 0 {
                digits.get(digit_idx as usize).copied().unwrap_or(0)
            } else {
                0
            };
            let group_str = format!("{d:04}");
            let take = remaining.min(4);
            out.push_str(&group_str[..take]);
            remaining -= take;
            frac_group += 1;
        }
    }

    Ok(out)
}

fn decode_pg_inet(raw: &[u8]) -> Result<String, String> {
    if raw.len() < 4 {
        return Err(format!(
            "truncated PG inet/cidr payload ({} bytes)",
            raw.len()
        ));
    }
    let family = raw[0];
    let bits = raw[1];
    let is_cidr = raw[2] != 0;
    let addr_len = raw[3] as usize;
    if raw.len() != 4 + addr_len {
        return Err(format!(
            "PG inet/cidr length mismatch: expected {}, got {}",
            4 + addr_len,
            raw.len()
        ));
    }
    match (family, addr_len) {
        (2, 4) => {
            let ip = Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]);
            if is_cidr || bits != 32 {
                Ok(format!("{ip}/{bits}"))
            } else {
                Ok(ip.to_string())
            }
        }
        (3, 16) => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&raw[4..20]);
            let ip = Ipv6Addr::from(octets);
            if is_cidr || bits != 128 {
                Ok(format!("{ip}/{bits}"))
            } else {
                Ok(ip.to_string())
            }
        }
        _ => Err(format!(
            "unsupported PG inet address family={family} len={addr_len}"
        )),
    }
}

fn quote_pg_array_element(val: &str, always_quote_text: bool) -> String {
    let needs_quote = always_quote_text
        && (val.is_empty()
            || val.eq_ignore_ascii_case("NULL")
            || val.bytes().any(|b| {
                b.is_ascii_whitespace() || matches!(b, b',' | b'{' | b'}' | b'"' | b'\\')
            }));
    if !needs_quote {
        return val.to_string();
    }
    let mut out = String::with_capacity(val.len() + 2);
    out.push('"');
    for ch in val.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn decode_pg_array_dim(
    raw: &[u8],
    pos: &mut usize,
    dims: &[usize],
    elem_ty: &Type,
    is_text_like: bool,
) -> Result<String, String> {
    let Some((&count, rest_dims)) = dims.split_first() else {
        return Ok(String::new());
    };
    let mut out = String::from("{");
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        if rest_dims.is_empty() {
            if *pos + 4 > raw.len() {
                return Err("truncated PG binary array element length".to_string());
            }
            let elem_len =
                i32::from_be_bytes([raw[*pos], raw[*pos + 1], raw[*pos + 2], raw[*pos + 3]]);
            *pos += 4;
            if elem_len < 0 {
                out.push_str("NULL");
            } else {
                let len = elem_len as usize;
                let end = pos
                    .checked_add(len)
                    .ok_or_else(|| "PG binary array element offset overflow".to_string())?;
                if end > raw.len() {
                    return Err("truncated PG binary array element payload".to_string());
                }
                let elem_bytes = &raw[*pos..end];
                *pos = end;
                let formatted = decode_pg_binary_to_string(elem_ty, elem_bytes)?;
                out.push_str(&quote_pg_array_element(&formatted, is_text_like));
            }
        } else {
            let sub = decode_pg_array_dim(raw, pos, rest_dims, elem_ty, is_text_like)?;
            out.push_str(&sub);
        }
    }
    out.push('}');
    Ok(out)
}

fn decode_pg_array(raw: &[u8]) -> Result<String, String> {
    if raw.len() < 12 {
        return Err(format!(
            "truncated PG binary array header ({} bytes)",
            raw.len()
        ));
    }
    let ndim = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let _has_null = i32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let elem_oid = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);

    if ndim == 0 {
        return Ok("{}".to_string());
    }
    if !(1..=6).contains(&ndim) {
        return Err(format!("invalid PG binary array ndim: {ndim}"));
    }
    let ndim_u = ndim as usize;
    let header_end = 12 + ndim_u * 8;
    if raw.len() < header_end {
        return Err("truncated PG binary array dimension descriptors".to_string());
    }

    let mut dims = Vec::with_capacity(ndim_u);
    let mut total_elems = 1usize;
    for i in 0..ndim_u {
        let base = 12 + i * 8;
        let dim_len = i32::from_be_bytes([raw[base], raw[base + 1], raw[base + 2], raw[base + 3]]);
        if dim_len < 0 {
            return Err(format!(
                "negative PG binary array dimension length: {dim_len}"
            ));
        }
        let d = dim_len as usize;
        total_elems = total_elems
            .checked_mul(d)
            .ok_or_else(|| "PG binary array element count overflow".to_string())?;
        if total_elems > 1_000_000 {
            return Err(format!(
                "PG binary array element count ({total_elems}) exceeds 1,000,000 safety limit"
            ));
        }
        dims.push(d);
    }
    let remaining_bytes = raw.len().saturating_sub(header_end);
    if total_elems > remaining_bytes / 4 {
        return Err(format!(
            "truncated PG binary array: {total_elems} elements cannot fit in {remaining_bytes} bytes"
        ));
    }

    let elem_ty = Type::from_oid(elem_oid).unwrap_or(Type::TEXT);
    let is_text_like = matches!(
        elem_ty,
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::JSON | Type::JSONB
    );
    let mut pos = header_end;
    decode_pg_array_dim(raw, &mut pos, &dims, &elem_ty, is_text_like)
}

fn is_pg_array_type(ty: &Type) -> bool {
    matches!(
        *ty,
        Type::BOOL_ARRAY
            | Type::INT2_ARRAY
            | Type::INT4_ARRAY
            | Type::INT8_ARRAY
            | Type::FLOAT4_ARRAY
            | Type::FLOAT8_ARRAY
            | Type::TEXT_ARRAY
            | Type::VARCHAR_ARRAY
            | Type::BPCHAR_ARRAY
            | Type::NAME_ARRAY
            | Type::UUID_ARRAY
            | Type::OID_ARRAY
            | Type::NUMERIC_ARRAY
            | Type::DATE_ARRAY
            | Type::TIME_ARRAY
            | Type::TIMESTAMP_ARRAY
            | Type::TIMESTAMPTZ_ARRAY
            | Type::JSON_ARRAY
            | Type::JSONB_ARRAY
            | Type::INET_ARRAY
            | Type::CIDR_ARRAY
            | Type::BYTEA_ARRAY
    ) || matches!(ty.kind(), tokio_postgres::types::Kind::Array(_))
}

fn decode_pg_timetz(raw: &[u8]) -> Result<String, String> {
    if raw.len() != 12 {
        return Err(format!("invalid PG TIMETZ byte length: {}", raw.len()));
    }
    let mut time_b = [0u8; 8];
    time_b.copy_from_slice(&raw[0..8]);
    let us = i64::from_be_bytes(time_b);
    let zone_west_secs = i32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let time_part = format_time_us(us);
    // PostgreSQL stores TIMETZ zone as seconds WEST of UTC (e.g. UTC+02:00 == -7200).
    let east_secs = -i64::from(zone_west_secs);
    let sign = if east_secs >= 0 { '+' } else { '-' };
    let abs_secs = east_secs.unsigned_abs();
    let off_h = abs_secs / 3600;
    let off_m = (abs_secs % 3600) / 60;
    let off_s = abs_secs % 60;
    if off_s == 0 {
        Ok(format!("{time_part}{sign}{off_h:02}:{off_m:02}"))
    } else {
        Ok(format!("{time_part}{sign}{off_h:02}:{off_m:02}:{off_s:02}"))
    }
}

fn decode_pg_interval(raw: &[u8]) -> Result<String, String> {
    if raw.len() != 16 {
        return Err(format!("invalid PG INTERVAL byte length: {}", raw.len()));
    }
    let mut us_b = [0u8; 8];
    us_b.copy_from_slice(&raw[0..8]);
    let us = i64::from_be_bytes(us_b);
    let days = i32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let months = i32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);

    let years = months / 12;
    let rem_months = months % 12;
    let mut parts: Vec<String> = Vec::new();
    if years != 0 {
        let unit = if years.abs() == 1 { "year" } else { "years" };
        parts.push(format!("{years} {unit}"));
    }
    if rem_months != 0 {
        let unit = if rem_months.abs() == 1 { "mon" } else { "mons" };
        parts.push(format!("{rem_months} {unit}"));
    }
    if days != 0 {
        let unit = if days.abs() == 1 { "day" } else { "days" };
        parts.push(format!("{days} {unit}"));
    }
    if us != 0 || parts.is_empty() {
        let neg = us < 0;
        let abs_us = i128::from(us).unsigned_abs();
        let total_secs = abs_us / 1_000_000;
        let rem_us = abs_us % 1_000_000;
        let hh = total_secs / 3600;
        let mm = (total_secs % 3600) / 60;
        let ss = total_secs % 60;
        let sign = if neg { "-" } else { "" };
        if rem_us == 0 {
            parts.push(format!("{sign}{hh:02}:{mm:02}:{ss:02}"));
        } else {
            let frac = format!("{rem_us:06}");
            let trimmed = frac.trim_end_matches('0');
            parts.push(format!("{sign}{hh:02}:{mm:02}:{ss:02}.{trimmed}"));
        }
    }
    Ok(parts.join(" "))
}

fn decode_pg_money(raw: &[u8]) -> Result<String, String> {
    if raw.len() != 8 {
        return Err(format!("invalid PG MONEY byte length: {}", raw.len()));
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(raw);
    let cents = i64::from_be_bytes(b);
    let neg = cents < 0;
    let abs_cents = i128::from(cents).unsigned_abs();
    let whole = abs_cents / 100;
    let frac = abs_cents % 100;
    let sign = if neg { "-" } else { "" };
    Ok(format!("{sign}{whole}.{frac:02}"))
}

fn decode_pg_macaddr(raw: &[u8]) -> Result<String, String> {
    if raw.len() != 6 {
        return Err(format!("invalid PG MACADDR byte length: {}", raw.len()));
    }
    Ok(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5]
    ))
}

fn decode_pg_macaddr8(raw: &[u8]) -> Result<String, String> {
    if raw.len() != 8 {
        return Err(format!("invalid PG MACADDR8 byte length: {}", raw.len()));
    }
    Ok(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7]
    ))
}

fn decode_pg_bit(raw: &[u8]) -> Result<String, String> {
    if raw.len() < 4 {
        return Err(format!(
            "truncated PG BIT/VARBIT payload ({} bytes)",
            raw.len()
        ));
    }
    let bit_len = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    if bit_len < 0 {
        return Err(format!("negative PG BIT length: {bit_len}"));
    }
    let nbits = bit_len as usize;
    let expected_len = 4usize
        .checked_add(nbits.div_ceil(8))
        .ok_or_else(|| "PG BIT length overflow".to_string())?;
    if raw.len() != expected_len {
        return Err(format!(
            "PG BIT length mismatch: expected {expected_len} bytes for {nbits} bits, got {}",
            raw.len()
        ));
    }
    let mut out = String::with_capacity(nbits);
    for i in 0..nbits {
        let byte = raw[4 + (i / 8)];
        let bit = (byte >> (7 - (i % 8))) & 1;
        out.push(if bit != 0 { '1' } else { '0' });
    }
    Ok(out)
}

fn quote_pg_range_bound(val: &str) -> String {
    let needs_quote = val.is_empty()
        || val.bytes().any(|b| {
            b.is_ascii_whitespace() || matches!(b, b',' | b'(' | b')' | b'[' | b']' | b'"' | b'\\')
        });
    if !needs_quote {
        return val.to_string();
    }
    let mut out = String::with_capacity(val.len() + 2);
    out.push('"');
    for ch in val.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn decode_pg_range(elem_ty: &Type, raw: &[u8]) -> Result<String, String> {
    const RANGE_EMPTY: u8 = 0x01;
    const RANGE_LB_INC: u8 = 0x02;
    const RANGE_UB_INC: u8 = 0x04;
    const RANGE_LB_INF: u8 = 0x08;
    const RANGE_UB_INF: u8 = 0x10;

    let Some(&flags) = raw.first() else {
        return Err("empty PG range binary payload".to_string());
    };
    if (flags & RANGE_EMPTY) != 0 {
        return Ok("empty".to_string());
    }

    let mut pos = 1usize;
    let lower = if (flags & RANGE_LB_INF) != 0 {
        String::new()
    } else {
        if pos + 4 > raw.len() {
            return Err("truncated PG range lower bound length".to_string());
        }
        let len = i32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        pos += 4;
        if len < 0 {
            return Err(format!("negative PG range lower bound length: {len}"));
        }
        let end = pos
            .checked_add(len as usize)
            .ok_or_else(|| "PG range lower bound offset overflow".to_string())?;
        if end > raw.len() {
            return Err("truncated PG range lower bound payload".to_string());
        }
        let decoded = decode_pg_binary_to_string(elem_ty, &raw[pos..end])?;
        pos = end;
        quote_pg_range_bound(&decoded)
    };

    let upper = if (flags & RANGE_UB_INF) != 0 {
        String::new()
    } else {
        if pos + 4 > raw.len() {
            return Err("truncated PG range upper bound length".to_string());
        }
        let len = i32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        pos += 4;
        if len < 0 {
            return Err(format!("negative PG range upper bound length: {len}"));
        }
        let end = pos
            .checked_add(len as usize)
            .ok_or_else(|| "PG range upper bound offset overflow".to_string())?;
        if end > raw.len() {
            return Err("truncated PG range upper bound payload".to_string());
        }
        let decoded = decode_pg_binary_to_string(elem_ty, &raw[pos..end])?;
        quote_pg_range_bound(&decoded)
    };

    let open = if (flags & RANGE_LB_INC) != 0 {
        '['
    } else {
        '('
    };
    let close = if (flags & RANGE_UB_INC) != 0 {
        ']'
    } else {
        ')'
    };
    Ok(format!("{open}{lower},{upper}{close}"))
}

fn decode_pg_multirange(range_ty: &Type, raw: &[u8]) -> Result<String, String> {
    if raw.len() < 4 {
        return Err(format!(
            "truncated PG multirange header ({} bytes)",
            raw.len()
        ));
    }
    let count = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let mut pos = 4usize;
    let mut parts = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        if pos + 4 > raw.len() {
            return Err("truncated PG multirange element length".to_string());
        }
        let len = i32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        pos += 4;
        if len < 0 {
            return Err(format!("negative PG multirange element length: {len}"));
        }
        let end = pos
            .checked_add(len as usize)
            .ok_or_else(|| "PG multirange element offset overflow".to_string())?;
        if end > raw.len() {
            return Err("truncated PG multirange element payload".to_string());
        }
        parts.push(decode_pg_binary_to_string(range_ty, &raw[pos..end])?);
        pos = end;
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

/// Pure-Rust decoder from PostgreSQL Extended Query Protocol binary wire bytes into
/// canonical lossless UTF-8 display strings.
pub fn decode_pg_binary_to_string(ty: &Type, raw: &[u8]) -> Result<String, String> {
    if is_pg_array_type(ty) {
        return decode_pg_array(raw);
    }
    if let Kind::Range(elem_ty) = ty.kind() {
        return decode_pg_range(elem_ty, raw);
    }
    if let Kind::Multirange(range_ty) = ty.kind() {
        return decode_pg_multirange(range_ty, raw);
    }

    match *ty {
        Type::BOOL => {
            if raw.len() != 1 {
                return Err(format!("invalid PG BOOL byte length: {}", raw.len()));
            }
            Ok(if raw[0] != 0 { "true" } else { "false" }.to_string())
        }
        Type::INT2 => {
            if raw.len() != 2 {
                return Err(format!("invalid PG INT2 byte length: {}", raw.len()));
            }
            Ok(i16::from_be_bytes([raw[0], raw[1]]).to_string())
        }
        Type::INT4 => {
            if raw.len() != 4 {
                return Err(format!("invalid PG INT4 byte length: {}", raw.len()));
            }
            Ok(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_string())
        }
        Type::INT8 => {
            if raw.len() != 8 {
                return Err(format!("invalid PG INT8 byte length: {}", raw.len()));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(i64::from_be_bytes(b).to_string())
        }
        Type::FLOAT4 => {
            if raw.len() != 4 {
                return Err(format!("invalid PG FLOAT4 byte length: {}", raw.len()));
            }
            Ok(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_string())
        }
        Type::FLOAT8 => {
            if raw.len() != 8 {
                return Err(format!("invalid PG FLOAT8 byte length: {}", raw.len()));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(f64::from_be_bytes(b).to_string())
        }
        Type::OID => {
            if raw.len() != 4 {
                return Err(format!("invalid PG OID byte length: {}", raw.len()));
            }
            Ok(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_string())
        }
        Type::UUID => {
            if raw.len() != 16 {
                return Err(format!("invalid PG UUID byte length: {}", raw.len()));
            }
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(raw);
            Ok(Uuid::from_bytes(bytes).hyphenated().to_string())
        }
        Type::DATE => {
            if raw.len() != 4 {
                return Err(format!("invalid PG DATE byte length: {}", raw.len()));
            }
            let days = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            Ok(format_pg_date_days(days))
        }
        Type::TIME => {
            if raw.len() != 8 {
                return Err(format!("invalid PG TIME byte length: {}", raw.len()));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            let us = i64::from_be_bytes(b);
            Ok(format_time_us(us))
        }
        Type::TIMETZ => decode_pg_timetz(raw),
        Type::TIMESTAMP => {
            if raw.len() != 8 {
                return Err(format!("invalid PG TIMESTAMP byte length: {}", raw.len()));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(format_pg_timestamp_us(i64::from_be_bytes(b), false))
        }
        Type::TIMESTAMPTZ => {
            if raw.len() != 8 {
                return Err(format!("invalid PG TIMESTAMPTZ byte length: {}", raw.len()));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(format_pg_timestamp_us(i64::from_be_bytes(b), true))
        }
        Type::INTERVAL => decode_pg_interval(raw),
        Type::MONEY => decode_pg_money(raw),
        Type::MACADDR => decode_pg_macaddr(raw),
        Type::MACADDR8 => decode_pg_macaddr8(raw),
        Type::BIT | Type::VARBIT => decode_pg_bit(raw),
        Type::INT4_RANGE => decode_pg_range(&Type::INT4, raw),
        Type::INT8_RANGE => decode_pg_range(&Type::INT8, raw),
        Type::NUM_RANGE => decode_pg_range(&Type::NUMERIC, raw),
        Type::TS_RANGE => decode_pg_range(&Type::TIMESTAMP, raw),
        Type::TSTZ_RANGE => decode_pg_range(&Type::TIMESTAMPTZ, raw),
        Type::DATE_RANGE => decode_pg_range(&Type::DATE, raw),
        Type::NUMERIC => decode_pg_numeric(raw),
        Type::INET | Type::CIDR => decode_pg_inet(raw),
        Type::JSONB => {
            if raw.first() != Some(&1u8) {
                return Err("unsupported PG JSONB binary version byte".to_string());
            }
            std::str::from_utf8(&raw[1..])
                .map(str::to_string)
                .map_err(|e| format!("invalid UTF-8 in PG JSONB: {e}"))
        }
        Type::BYTEA => Ok(encode_hex(raw)),
        _ => match std::str::from_utf8(raw) {
            Ok(text) => Ok(text.to_string()),
            Err(_) => Ok(encode_hex(raw)),
        },
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(2 + bytes.len() * 2);
    hex.push_str("0x");
    for &byte in bytes {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn build_pg_batch(
    schema: &Arc<Schema>,
    kinds: &[PgArrowKind],
    pg_types: &[Type],
    rows: &[Row],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (idx, (&kind, pg_ty)) in kinds.iter().zip(pg_types.iter()).enumerate() {
        let array: ArrayRef = match kind {
            PgArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match row.try_get::<_, Option<bool>>(idx) {
                        Ok(Some(v)) => b.append_value(v),
                        Ok(None) => b.append_null(),
                        Err(e) => {
                            return Err(CairnError::protocol(format!(
                                "failed decoding PostgreSQL BOOL column {idx}: {e}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Int32 => {
                let mut b = Int32Builder::with_capacity(n);
                for row in rows {
                    if *pg_ty == Type::INT2 {
                        match row.try_get::<_, Option<i16>>(idx) {
                            Ok(Some(v)) => b.append_value(i32::from(v)),
                            Ok(None) => b.append_null(),
                            Err(e) => {
                                return Err(CairnError::protocol(format!(
                                    "failed decoding PostgreSQL INT2 column {idx}: {e}"
                                )));
                            }
                        }
                    } else {
                        match row.try_get::<_, Option<i32>>(idx) {
                            Ok(Some(v)) => b.append_value(v),
                            Ok(None) => b.append_null(),
                            Err(e) => {
                                return Err(CairnError::protocol(format!(
                                    "failed decoding PostgreSQL INT4 column {idx}: {e}"
                                )));
                            }
                        }
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.try_get::<_, Option<i64>>(idx) {
                        Ok(Some(v)) => b.append_value(v),
                        Ok(None) => b.append_null(),
                        Err(e) => {
                            return Err(CairnError::protocol(format!(
                                "failed decoding PostgreSQL INT8 column {idx}: {e}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    if *pg_ty == Type::FLOAT4 {
                        match row.try_get::<_, Option<f32>>(idx) {
                            Ok(Some(v)) => b.append_value(f64::from(v)),
                            Ok(None) => b.append_null(),
                            Err(e) => {
                                return Err(CairnError::protocol(format!(
                                    "failed decoding PostgreSQL FLOAT4 column {idx}: {e}"
                                )));
                            }
                        }
                    } else {
                        match row.try_get::<_, Option<f64>>(idx) {
                            Ok(Some(v)) => b.append_value(v),
                            Ok(None) => b.append_null(),
                            Err(e) => {
                                return Err(CairnError::protocol(format!(
                                    "failed decoding PostgreSQL FLOAT8 column {idx}: {e}"
                                )));
                            }
                        }
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.try_get::<_, Option<Vec<u8>>>(idx) {
                        Ok(Some(bytes)) => b.append_value(&bytes),
                        Ok(None) => b.append_null(),
                        Err(e) => {
                            return Err(CairnError::protocol(format!(
                                "failed decoding PostgreSQL BYTEA column {idx}: {e}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.try_get::<_, Option<RawTextCell>>(idx) {
                        Ok(Some(raw)) => b.append_value(raw.0),
                        Ok(None) => b.append_null(),
                        Err(e) => {
                            return Err(CairnError::protocol(format!(
                                "failed decoding PostgreSQL `{}` column {idx}: {e}",
                                pg_ty.name()
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

/// Lossless PostgreSQL binary/text extractor decoding all standard PG wire types
/// (`UUID`, `DATE`, `TIME`, `TIMESTAMP`, `TIMESTAMPTZ`, `NUMERIC`, `OID`, `INET`/`CIDR`,
/// `JSONB`, arrays, enums, and UTF-8 text) cleanly without silent data corruption.
struct RawTextCell(String);

impl<'a> tokio_postgres::types::FromSql<'a> for RawTextCell {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        decode_pg_binary_to_string(ty, raw)
            .map(Self)
            .map_err(|msg| -> Box<dyn std::error::Error + Sync + Send> { msg.into() })
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

/// Zero-allocation wire-byte length probe for PostgreSQL row byte-budget batch flushing.
struct RawCellLen(usize);

impl<'a> tokio_postgres::types::FromSql<'a> for RawCellLen {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw.len()))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn estimate_pg_row_bytes(row: &Row, var_len_cols: &[usize]) -> usize {
    let mut total = 32usize.saturating_add(row.len().saturating_mul(16));
    for &idx in var_len_cols {
        if let Ok(Some(RawCellLen(len))) = row.try_get::<_, Option<RawCellLen>>(idx) {
            total = total.saturating_add(len);
        }
    }
    total
}

async fn stream_pg_rows_to_arrow(
    client: &Client,
    stmt: &tokio_postgres::Statement,
    spill_dir: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> CairnResult<(ArrowPageHandle, Vec<ColumnSummary>)> {
    let cols = stmt.columns();
    let pg_types: Vec<Type> = cols.iter().map(|c| c.type_().clone()).collect();
    let kinds: Vec<PgArrowKind> = pg_types.iter().map(PgArrowKind::from_pg_type).collect();

    let fields: Vec<Field> = cols
        .iter()
        .zip(kinds.iter())
        .map(|(c, k)| Field::new(c.name(), k.arrow_type(), true))
        .collect();
    let summaries: Vec<ColumnSummary> = cols
        .iter()
        .map(|c| ColumnSummary {
            name: c.name().to_string(),
            data_type: c.type_().name().to_string(),
            nullable: true,
        })
        .collect();

    let schema = Arc::new(Schema::new(fields));
    let mut writer = ArrowPageWriter::create(spill_dir, Arc::clone(&schema))?;

    let empty_params: [&(dyn tokio_postgres::types::ToSql + Sync); 0] = [];
    let stream = tokio::select! {
        () = cancel.cancelled() => return Err(CairnError::Cancelled),
        r = client.query_raw(stmt, empty_params) => r.map_err(map_pg_error)?,
    };
    futures_util::pin_mut!(stream);

    let var_len_cols: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter_map(|(idx, kind)| {
            matches!(kind, PgArrowKind::Binary | PgArrowKind::Utf8).then_some(idx)
        })
        .collect();
    let mut chunk: Vec<Row> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
    let mut chunk_bytes: usize = 0;
    loop {
        let next_row = tokio::select! {
            () = cancel.cancelled() => return Err(CairnError::Cancelled),
            r = stream.try_next() => r.map_err(map_pg_error)?,
        };
        let Some(row) = next_row else {
            break;
        };
        chunk_bytes = chunk_bytes.saturating_add(estimate_pg_row_bytes(&row, &var_len_cols));
        chunk.push(row);
        if chunk.len() >= STREAM_BATCH_ROWS || chunk_bytes >= STREAM_BATCH_MAX_BYTES {
            let batch = build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
            writer.write_batch(&batch)?;
            chunk.clear();
            chunk_bytes = 0;
        }
    }

    if !chunk.is_empty() {
        let batch = build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
        writer.write_batch(&batch)?;
    }

    let handle = writer.finish()?;
    Ok((handle, summaries))
}

impl PostgresConnectOptions {
    /// Resolve short-lived Cloud IAM password (`AwsRdsIam`, `GcpCloudSqlIam`, `AzureEntra*`)
    /// from `config` + `CredentialProvider` and inject it into `self.password`.
    ///
    /// Returns `Ok(true)` if a Cloud IAM token was injected, or `Ok(false)` when standard auth applies.
    pub async fn apply_cloud_iam(
        &mut self,
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        cancel: &CancellationToken,
    ) -> CairnResult<bool> {
        let mut effective_cfg = config.clone();
        effective_cfg.tls_enabled = self.tls.enabled;
        if effective_cfg.host.is_none() && !self.host.is_empty() {
            effective_cfg.host = Some(self.host.clone());
        }
        if effective_cfg.port.is_none() {
            effective_cfg.port = Some(self.port);
        }
        if effective_cfg.username.is_none() && !self.username.is_empty() {
            effective_cfg.username = Some(self.username.clone());
        }
        if let Some(resolved) =
            resolve_sql_cloud_iam_secret(&effective_cfg, creds, runtime, cancel).await?
        {
            self.password = Some(resolved.secret);
            return Ok(true);
        }
        Ok(false)
    }
}

pub fn map_pg_error(err: tokio_postgres::Error) -> CairnError {
    if err.is_closed() {
        return CairnError::network(err.to_string());
    }
    if let Some(db_err) = err.as_db_error() {
        let code = db_err.code().code();
        // 57014 = query_canceled
        if code == "57014" {
            return CairnError::Cancelled;
        }
        // 25006 = read_only_sql_transaction
        if code == "25006" {
            return CairnError::read_only_violation(db_err.message());
        }
        // 28P01 / 28000 = invalid_password / auth
        if code.starts_with("28") {
            return CairnError::auth_failed(db_err.message());
        }
        return CairnError::protocol(err.to_string());
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("connection closed")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("io error")
    {
        return CairnError::network(msg);
    }
    CairnError::protocol(msg)
}

#[async_trait]
impl DataSourceDriver for PostgresDriver {
    fn engine_id(&self) -> EngineId {
        self.flavor.engine_id()
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let (client, _) = self.ensure_client().await?;
        let row = client
            .query_one("SELECT version()", &[])
            .await
            .map_err(map_pg_error)?;
        let ver: String = row.try_get(0).map_err(map_pg_error)?;
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(ver),
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        self.stop_active_stream().await;
        let pending_tokens: Vec<CancelToken> = self
            .active_requests
            .lock()
            .map(|mut guard| guard.drain().map(|(_, tok)| tok).collect())
            .unwrap_or_default();
        for tok in pending_tokens {
            Self::send_cancel(
                tok,
                self.tls_for_cancel.clone(),
                self.tls_hostname.clone(),
                self.tunnel_local_addr,
            )
            .await;
        }
        {
            let mut state = self.conn_state.write().await;
            if let Some(task) = state.conn_task.take() {
                task.abort();
            }
        }
        let mut tunnel_guard = self.tunnel.lock().await;
        if let Some(tunnel) = tunnel_guard.take() {
            tunnel.close().await;
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for PostgresDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Postgres
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let (client, _) = self.ensure_client().await?;
        if self.flavor == PgFlavor::CockroachDb {
            return introspect_cockroach_schema(&client).await;
        }
        if self.flavor == PgFlavor::Redshift {
            return introspect_redshift_schema(&client).await;
        }

        // Query tables, partitioned tables, views, and materialized views uniformly via pg_class.
        let table_rows = client
            .query(
                "SELECT ns.nspname, c.relname, c.relkind::text \
                 FROM pg_class c \
                 JOIN pg_namespace ns ON ns.oid = c.relnamespace \
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                   AND ns.nspname NOT IN ('pg_catalog', 'information_schema') \
                   AND ns.nspname NOT LIKE 'pg_toast%' \
                 ORDER BY ns.nspname, c.relname",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        let col_rows = client
            .query(
                "SELECT ns.nspname, c.relname, a.attname, \
                        pg_catalog.format_type(a.atttypid, a.atttypmod), \
                        NOT a.attnotnull, pg_get_expr(d.adbin, d.adrelid), \
                        EXISTS ( \
                            SELECT 1 FROM pg_index ix \
                            WHERE ix.indrelid = c.oid \
                              AND ix.indisprimary \
                              AND a.attnum = ANY(ix.indkey) \
                        ) AS is_pk \
                 FROM pg_attribute a \
                 JOIN pg_class c ON c.oid = a.attrelid \
                 JOIN pg_namespace ns ON ns.oid = c.relnamespace \
                 LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                   AND ns.nspname NOT IN ('pg_catalog', 'information_schema') \
                   AND ns.nspname NOT LIKE 'pg_toast%' \
                   AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY ns.nspname, c.relname, a.attnum",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        // Preserve exact composite index column ordering via unnest(ix.indkey) WITH ORDINALITY.
        let idx_rows = client
            .query(
                "SELECT ns.nspname, t.relname, i.relname, ix.indisunique, a.attname \
                 FROM pg_index ix \
                 JOIN pg_class t ON t.oid = ix.indrelid \
                 JOIN pg_class i ON i.oid = ix.indexrelid \
                 JOIN pg_namespace ns ON ns.oid = t.relnamespace \
                 JOIN LATERAL unnest(ix.indkey) WITH ORDINALITY AS k(attnum, ord) ON true \
                 JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum \
                 WHERE ns.nspname NOT IN ('pg_catalog', 'information_schema') \
                   AND ns.nspname NOT LIKE 'pg_toast%' \
                 ORDER BY ns.nspname, t.relname, i.relname, k.ord",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        // Preserve exact composite foreign key column ordering via unnest(conkey, confkey) WITH ORDINALITY.
        let fk_rows = client
            .query(
                "SELECT ns.nspname, t.relname, c.conname, \
                        ref_ns.nspname, ref_t.relname, \
                        src_col.attname, ref_col.attname \
                 FROM pg_constraint c \
                 JOIN pg_class t ON t.oid = c.conrelid \
                 JOIN pg_namespace ns ON ns.oid = t.relnamespace \
                 JOIN pg_class ref_t ON ref_t.oid = c.confrelid \
                 JOIN pg_namespace ref_ns ON ref_ns.oid = ref_t.relnamespace \
                 JOIN LATERAL unnest(c.conkey, c.confkey) WITH ORDINALITY AS cols(src_attnum, ref_attnum, ord) ON true \
                 JOIN pg_attribute src_col ON src_col.attrelid = t.oid AND src_col.attnum = cols.src_attnum \
                 JOIN pg_attribute ref_col ON ref_col.attrelid = ref_t.oid AND ref_col.attnum = cols.ref_attnum \
                 WHERE c.contype = 'f' \
                   AND ns.nspname NOT IN ('pg_catalog', 'information_schema') \
                   AND ns.nspname NOT LIKE 'pg_toast%' \
                 ORDER BY ns.nspname, t.relname, c.conname, cols.ord",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
        for r in col_rows {
            let schema_name: String = r.try_get(0).map_err(map_pg_error)?;
            let table_name: String = r.try_get(1).map_err(map_pg_error)?;
            let col = ColumnMeta {
                name: r.try_get(2).map_err(map_pg_error)?,
                data_type: r.try_get(3).map_err(map_pg_error)?,
                nullable: r.try_get(4).map_err(map_pg_error)?,
                default_expr: r.try_get(5).map_err(map_pg_error)?,
                is_primary_key: r.try_get(6).map_err(map_pg_error)?,
            };
            cols_by_table
                .entry((schema_name, table_name))
                .or_default()
                .push(col);
        }

        let mut idx_by_table: HashMap<(String, String), HashMap<String, (bool, Vec<String>)>> =
            HashMap::new();
        for r in idx_rows {
            let schema_name: String = r.try_get(0).map_err(map_pg_error)?;
            let table_name: String = r.try_get(1).map_err(map_pg_error)?;
            let idx_name: String = r.try_get(2).map_err(map_pg_error)?;
            let unique: bool = r.try_get(3).map_err(map_pg_error)?;
            let col_name: String = r.try_get(4).map_err(map_pg_error)?;
            let entry = idx_by_table
                .entry((schema_name, table_name))
                .or_default()
                .entry(idx_name)
                .or_insert_with(|| (unique, Vec::new()));
            entry.1.push(col_name);
        }

        let mut fk_by_table: FkGroupMap = HashMap::new();
        for r in fk_rows {
            let schema_name: String = r.try_get(0).map_err(map_pg_error)?;
            let table_name: String = r.try_get(1).map_err(map_pg_error)?;
            let con_name: String = r.try_get(2).map_err(map_pg_error)?;
            let ref_schema: String = r.try_get(3).map_err(map_pg_error)?;
            let ref_table: String = r.try_get(4).map_err(map_pg_error)?;
            let src_col: String = r.try_get(5).map_err(map_pg_error)?;
            let ref_col: String = r.try_get(6).map_err(map_pg_error)?;
            let qualified_ref = if ref_schema == schema_name {
                ref_table
            } else {
                format!("{ref_schema}.{ref_table}")
            };
            let entry = fk_by_table
                .entry((schema_name, table_name))
                .or_default()
                .entry(con_name)
                .or_insert_with(|| (qualified_ref, Vec::new(), Vec::new()));
            entry.1.push(src_col);
            entry.2.push(ref_col);
        }

        let mut namespaces_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for r in table_rows {
            let schema_name: String = r.try_get(0).map_err(map_pg_error)?;
            let table_name: String = r.try_get(1).map_err(map_pg_error)?;
            let relkind: String = r.try_get(2).map_err(map_pg_error)?;
            let key = (schema_name.clone(), table_name.clone());
            let columns = cols_by_table.remove(&key).unwrap_or_default();
            let mut indexes: Vec<IndexMeta> = idx_by_table
                .remove(&key)
                .map(|m| {
                    m.into_iter()
                        .map(|(name, (unique, columns))| IndexMeta {
                            name,
                            columns,
                            unique,
                        })
                        .collect()
                })
                .unwrap_or_default();
            indexes.sort_by(|a, b| a.name.cmp(&b.name));
            let foreign_keys: Vec<ForeignKeyMeta> = fk_by_table
                .remove(&key)
                .map(|m| {
                    m.into_iter()
                        .map(|(name, (referenced_table, columns, referenced_columns))| {
                            ForeignKeyMeta {
                                name,
                                columns,
                                referenced_table,
                                referenced_columns,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            let kind = match relkind.as_str() {
                "v" => "view".to_string(),
                "m" => "materialized_view".to_string(),
                "f" => "foreign_table".to_string(),
                _ => "table".to_string(),
            };

            namespaces_map
                .entry(schema_name)
                .or_default()
                .push(TableMeta {
                    name: table_name,
                    kind,
                    columns,
                    indexes,
                    foreign_keys,
                    parent_table: None,
                });
        }

        let mut namespaces: Vec<SchemaNamespace> = namespaces_map
            .into_iter()
            .map(|(name, tables)| SchemaNamespace { name, tables })
            .collect();
        namespaces.sort_by(|a, b| a.name.cmp(&b.name));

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
        if self.is_read_only() || ctx.read_only {
            ensure_pg_read_only_safe(sql)?;
        }
        self.stop_active_stream().await;

        let (client, cancel_token) = self.ensure_client().await?;
        let request_id = ctx.request_id;
        {
            let mut active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, cancel_token);
        }

        let watcher_done = tokio_util::sync::CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_token_ctx = ctx.cancel.clone();
        let active_for_watcher = Arc::clone(&self.active_requests);
        let tls_cancel = self.tls_for_cancel.clone();
        let tls_host = self.tls_hostname.clone();
        let tunnel_addr = self.tunnel_local_addr;
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_token_ctx.cancelled() => {
                    let tok = active_for_watcher
                        .lock()
                        .ok()
                        .and_then(|mut active| active.remove(&request_id));
                    if let Some(pg_cancel) = tok {
                        Self::send_cancel(pg_cancel, tls_cancel, tls_host, tunnel_addr).await;
                    }
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let started = Instant::now();
        let result = async {
            let stmt = tokio::select! {
                () = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                r = client.prepare(sql) => r.map_err(map_pg_error)?,
            };
            if !stmt.columns().is_empty() {
                let (handle, columns) =
                    stream_pg_rows_to_arrow(&client, &stmt, &self.spill_dir, &ctx.cancel).await?;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                })
            } else {
                let affected = tokio::select! {
                    () = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                    r = client.execute(&stmt, &[]) => r.map_err(map_pg_error)?,
                };
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RelationalExecutionOutcome::Affected {
                    rows_affected: affected,
                    elapsed_ms,
                })
            }
        }
        .await;

        watcher_done.cancel();
        let _ = watcher.await;
        let remaining_tok = self
            .active_requests
            .lock()
            .ok()
            .and_then(|mut active| active.remove(&request_id));
        if matches!(result, Err(CairnError::Cancelled)) {
            if let Some(pg_cancel) = remaining_tok {
                Self::send_cancel(
                    pg_cancel,
                    self.tls_for_cancel.clone(),
                    self.tls_hostname.clone(),
                    self.tunnel_local_addr,
                )
                .await;
            }
            // Wait briefly for the backend to finish processing the single cancel request and
            // return ReadyForQuery so the next statement on this session cannot be hit by a late cancel.
            let _ = tokio::time::timeout(Duration::from_millis(500), client.simple_query("")).await;
        }

        if result.is_ok() {
            update_tx_state_from_sql(&self.in_transaction, sql);
        }

        result
    }

    async fn execute_query_progressive(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<ProgressiveExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            ensure_pg_read_only_safe(sql)?;
        }

        let stmts = split_statements(sql, SqlDialect::Postgres);
        if stmts.len() != 1 || stmts[0].kind != StatementKind::Read {
            return Ok(ProgressiveExecutionOutcome::Complete(
                self.execute_query(ctx, sql).await?,
            ));
        }

        self.stop_active_stream().await;
        let (client, cancel_token) = self.ensure_client().await?;
        let request_id = ctx.request_id;
        {
            let mut active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, cancel_token);
        }

        let request_cancel = ctx.cancel.child_token();
        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_token_ctx = request_cancel.clone();
        let active_for_watcher = Arc::clone(&self.active_requests);
        let tls_cancel = self.tls_for_cancel.clone();
        let tls_host = self.tls_hostname.clone();
        let tunnel_addr = self.tunnel_local_addr;
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_token_ctx.cancelled() => {
                    let tok = active_for_watcher
                        .lock()
                        .ok()
                        .and_then(|mut active| active.remove(&request_id));
                    if let Some(pg_cancel) = tok {
                        Self::send_cancel(pg_cancel, tls_cancel, tls_host, tunnel_addr).await;
                    }
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let (first_tx, first_rx) = oneshot::channel();
        let sql_owned = sql.to_string();
        let spill_dir = self.spill_dir.clone();
        let active_requests = Arc::clone(&self.active_requests);
        let active_stream = Arc::clone(&self.active_stream);
        let tls_cancel_post = self.tls_for_cancel.clone();
        let tls_host_post = self.tls_hostname.clone();
        let tunnel_addr_post = self.tunnel_local_addr;
        let started = Instant::now();

        tokio::spawn(async move {
            let mut cancelled = false;
            let mut prog_handle: Option<Arc<ProgressiveArrowHandle>> = None;

            let prep_res: CairnResult<tokio_postgres::Statement> = tokio::select! {
                () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                r = client.prepare(&sql_owned) => r.map_err(map_pg_error),
            };

            match prep_res {
                Err(e) => {
                    if matches!(e, CairnError::Cancelled) {
                        cancelled = true;
                    }
                    let _ = first_tx.send(Err(e));
                }
                Ok(stmt) if stmt.columns().is_empty() => {
                    let exec_res = tokio::select! {
                        () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                        r = client.execute(&stmt, &[]) => r.map_err(map_pg_error),
                    };
                    if matches!(exec_res, Err(CairnError::Cancelled)) {
                        cancelled = true;
                    }
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let _ = first_tx.send(exec_res.map(|affected| {
                        ProgressiveExecutionOutcome::Complete(
                            RelationalExecutionOutcome::Affected {
                                rows_affected: affected,
                                elapsed_ms,
                            },
                        )
                    }));
                }
                Ok(stmt) => {
                    let cols = stmt.columns();
                    let pg_types: Vec<Type> = cols.iter().map(|c| c.type_().clone()).collect();
                    let kinds: Vec<PgArrowKind> =
                        pg_types.iter().map(PgArrowKind::from_pg_type).collect();
                    let fields: Vec<Field> = cols
                        .iter()
                        .zip(kinds.iter())
                        .map(|(c, k)| Field::new(c.name(), k.arrow_type(), true))
                        .collect();
                    let summaries: Vec<ColumnSummary> = cols
                        .iter()
                        .map(|c| ColumnSummary {
                            name: c.name().to_string(),
                            data_type: c.type_().name().to_string(),
                            nullable: true,
                        })
                        .collect();
                    let schema = Arc::new(Schema::new(fields));
                    let var_len_cols: Vec<usize> = kinds
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, kind)| {
                            matches!(kind, PgArrowKind::Binary | PgArrowKind::Utf8).then_some(idx)
                        })
                        .collect();

                    let empty_params: [&(dyn tokio_postgres::types::ToSql + Sync); 0] = [];
                    let stream_res = tokio::select! {
                        () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                        r = client.query_raw(&stmt, empty_params) => r.map_err(map_pg_error),
                    };

                    match stream_res {
                        Err(e) => {
                            if matches!(e, CairnError::Cancelled) {
                                cancelled = true;
                            }
                            let _ = first_tx.send(Err(e));
                        }
                        Ok(stream) => {
                            futures_util::pin_mut!(stream);
                            let mut chunk: Vec<Row> =
                                Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
                            let mut chunk_bytes: usize = 0;
                            let mut hit_eof = false;
                            let mut first_err: Option<CairnError> = None;

                            while chunk.len() < STREAM_BATCH_ROWS
                                && chunk_bytes < STREAM_BATCH_MAX_BYTES
                            {
                                let next_row = tokio::select! {
                                    () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                                    r = stream.try_next() => r.map_err(map_pg_error),
                                };
                                match next_row {
                                    Ok(Some(row)) => {
                                        chunk_bytes = chunk_bytes.saturating_add(
                                            estimate_pg_row_bytes(&row, &var_len_cols),
                                        );
                                        chunk.push(row);
                                    }
                                    Ok(None) => {
                                        hit_eof = true;
                                        break;
                                    }
                                    Err(e) => {
                                        first_err = Some(e);
                                        break;
                                    }
                                }
                            }

                            let mut peeked_row: Option<Row> = None;
                            if first_err.is_none() && !hit_eof {
                                let peek = tokio::select! {
                                    () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                                    r = stream.try_next() => r.map_err(map_pg_error),
                                };
                                match peek {
                                    Ok(Some(row)) => peeked_row = Some(row),
                                    Ok(None) => hit_eof = true,
                                    Err(e) => first_err = Some(e),
                                }
                            }

                            if let Some(e) = first_err {
                                if matches!(e, CairnError::Cancelled) {
                                    cancelled = true;
                                }
                                let _ = first_tx.send(Err(e));
                            } else {
                                let seg0_res: CairnResult<ArrowPageHandle> = async {
                                    let mut writer =
                                        ArrowPageWriter::create(&spill_dir, Arc::clone(&schema))?;
                                    let mut seg0_rows: usize = 0;
                                    let mut seg0_bytes: usize = 0;
                                    if !chunk.is_empty() {
                                        let batch =
                                            build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
                                        writer.write_batch(&batch)?;
                                        seg0_rows = seg0_rows.saturating_add(batch.num_rows());
                                        seg0_bytes = seg0_bytes.saturating_add(chunk_bytes);
                                        chunk.clear();
                                        chunk_bytes = 0;
                                    }

                                    while !hit_eof
                                        && seg0_rows < PROGRESSIVE_SYNC_GRACE_ROWS
                                        && seg0_bytes < STREAM_BATCH_MAX_BYTES
                                        && started.elapsed() < PROGRESSIVE_SYNC_GRACE_DURATION
                                    {
                                        if let Some(row) = peeked_row.take() {
                                            chunk_bytes = chunk_bytes.saturating_add(
                                                estimate_pg_row_bytes(&row, &var_len_cols),
                                            );
                                            chunk.push(row);
                                        }
                                        while chunk.len() < STREAM_BATCH_ROWS
                                            && chunk_bytes < STREAM_BATCH_MAX_BYTES
                                        {
                                            let next_row = tokio::select! {
                                                () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                                                r = stream.try_next() => r.map_err(map_pg_error),
                                            }?;
                                            match next_row {
                                                Some(row) => {
                                                    chunk_bytes = chunk_bytes.saturating_add(
                                                        estimate_pg_row_bytes(&row, &var_len_cols),
                                                    );
                                                    chunk.push(row);
                                                }
                                                None => {
                                                    hit_eof = true;
                                                    break;
                                                }
                                            }
                                        }
                                        if chunk.is_empty() {
                                            hit_eof = true;
                                            break;
                                        }
                                        let batch =
                                            build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
                                        writer.write_batch(&batch)?;
                                        seg0_rows = seg0_rows.saturating_add(batch.num_rows());
                                        seg0_bytes = seg0_bytes.saturating_add(chunk_bytes);
                                        chunk.clear();
                                        chunk_bytes = 0;

                                        if !hit_eof
                                            && (seg0_rows >= PROGRESSIVE_SYNC_GRACE_ROWS
                                                || seg0_bytes >= STREAM_BATCH_MAX_BYTES
                                                || started.elapsed()
                                                    >= PROGRESSIVE_SYNC_GRACE_DURATION)
                                        {
                                            let peek = tokio::select! {
                                                () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                                                r = stream.try_next() => r.map_err(map_pg_error),
                                            }?;
                                            match peek {
                                                Some(row) => peeked_row = Some(row),
                                                None => hit_eof = true,
                                            }
                                        }
                                    }

                                    writer.finish()
                                }
                                .await;

                                match seg0_res {
                                    Err(e) => {
                                        if matches!(e, CairnError::Cancelled) {
                                            cancelled = true;
                                        }
                                        let _ = first_tx.send(Err(e));
                                    }
                                    Ok(seg0) => {
                                        let first_page_ms =
                                            u64::try_from(started.elapsed().as_millis())
                                                .unwrap_or(u64::MAX);
                                        if hit_eof && peeked_row.is_none() {
                                            let _ = first_tx.send(Ok(
                                                ProgressiveExecutionOutcome::Complete(
                                                    RelationalExecutionOutcome::ResultSet {
                                                        handle: seg0,
                                                        columns: summaries,
                                                        elapsed_ms: first_page_ms,
                                                    },
                                                ),
                                            ));
                                        } else {
                                            let prog = ProgressiveArrowHandle::from_first_segment(
                                                seg0,
                                                request_cancel.clone(),
                                                started,
                                                false,
                                            );
                                            if let Ok(mut slot) = active_stream.lock() {
                                                *slot = Some(Arc::clone(&prog));
                                            }
                                            prog_handle = Some(Arc::clone(&prog));

                                            if first_tx
                                                .send(Ok(ProgressiveExecutionOutcome::Streaming {
                                                    handle: Arc::clone(&prog),
                                                    columns: summaries,
                                                    first_page_ms,
                                                }))
                                                .is_err()
                                            {
                                                cancelled = true;
                                                prog.cancel();
                                            } else {
                                                let tail_res: CairnResult<()> = async {
                                                    let mut seg_writer = ArrowPageWriter::create(
                                                        &spill_dir,
                                                        Arc::clone(&schema),
                                                    )?;
                                                    let mut seg_rows: usize = 0;
                                                    let mut seg_bytes: usize = 0;
                                                    let mut seg_started = Instant::now();

                                                    if let Some(row) = peeked_row.take() {
                                                        chunk_bytes = chunk_bytes.saturating_add(
                                                            estimate_pg_row_bytes(
                                                                &row,
                                                                &var_len_cols,
                                                            ),
                                                        );
                                                        chunk.push(row);
                                                    }

                                                    let mut stream_eof = false;
                                                    loop {
                                                        while chunk.len() < STREAM_BATCH_ROWS
                                                            && chunk_bytes < STREAM_BATCH_MAX_BYTES
                                                        {
                                                            let next_row = tokio::select! {
                                                                () = request_cancel.cancelled() => Err(CairnError::Cancelled),
                                                                r = stream.try_next() => r.map_err(map_pg_error),
                                                            }?;
                                                            match next_row {
                                                                Some(row) => {
                                                                    chunk_bytes = chunk_bytes
                                                                        .saturating_add(
                                                                            estimate_pg_row_bytes(
                                                                                &row,
                                                                                &var_len_cols,
                                                                            ),
                                                                        );
                                                                    chunk.push(row);
                                                                }
                                                                None => {
                                                                    stream_eof = true;
                                                                    break;
                                                                }
                                                            }
                                                        }

                                                        if !chunk.is_empty() {
                                                            let batch = build_pg_batch(
                                                                &schema,
                                                                &kinds,
                                                                &pg_types,
                                                                &chunk,
                                                            )?;
                                                            let batch_rows = batch.num_rows();
                                                            seg_writer.write_batch(&batch)?;
                                                            seg_rows =
                                                                seg_rows.saturating_add(batch_rows);
                                                            seg_bytes =
                                                                seg_bytes.saturating_add(chunk_bytes);
                                                            chunk.clear();
                                                            chunk_bytes = 0;

                                                            if !stream_eof
                                                                && (seg_rows
                                                                    >= PROGRESSIVE_SEGMENT_ROWS
                                                                    || seg_bytes
                                                                        >= PROGRESSIVE_SEGMENT_MAX_BYTES
                                                                    || seg_started.elapsed()
                                                                        >= PROGRESSIVE_SEGMENT_FLUSH_INTERVAL)
                                                            {
                                                                let finished_seg =
                                                                    seg_writer.finish()?;
                                                                prog.push_segment(finished_seg)?;
                                                                seg_writer =
                                                                    ArrowPageWriter::create(
                                                                        &spill_dir,
                                                                        Arc::clone(&schema),
                                                                    )?;
                                                                seg_rows = 0;
                                                                seg_bytes = 0;
                                                                seg_started = Instant::now();
                                                            }
                                                        }

                                                        if stream_eof {
                                                            break;
                                                        }
                                                    }

                                                    if seg_rows > 0 {
                                                        let final_seg = seg_writer.finish()?;
                                                        prog.push_segment(final_seg)?;
                                                    }
                                                    Ok(())
                                                }
                                                .await;

                                                let total_elapsed =
                                                    u64::try_from(started.elapsed().as_millis())
                                                        .unwrap_or(u64::MAX);
                                                match tail_res {
                                                    Ok(()) => prog.mark_complete(total_elapsed),
                                                    Err(CairnError::Cancelled) => {
                                                        cancelled = true;
                                                        prog.mark_failed(
                                                            "Query cancelled".to_string(),
                                                            total_elapsed,
                                                        );
                                                    }
                                                    Err(e) => {
                                                        prog.mark_failed(
                                                            e.to_string(),
                                                            total_elapsed,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            watcher_done.cancel();
            let _ = watcher.await;
            let remaining_tok = active_requests
                .lock()
                .ok()
                .and_then(|mut active| active.remove(&request_id));
            if cancelled {
                if let Some(pg_cancel) = remaining_tok {
                    Self::send_cancel(pg_cancel, tls_cancel_post, tls_host_post, tunnel_addr_post)
                        .await;
                }
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), client.simple_query("")).await;
            }
            if let Some(prog) = prog_handle {
                if !prog.is_complete() {
                    let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    prog.mark_failed("Query cancelled".to_string(), elapsed);
                }
                if let Ok(mut slot) = active_stream.lock() {
                    if slot
                        .as_ref()
                        .is_some_and(|h| h.session_id == prog.session_id)
                    {
                        *slot = None;
                    }
                }
            }
        });

        first_rx.await.map_err(|_| {
            CairnError::internal("postgres progressive query worker terminated unexpectedly")
        })?
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let token = {
            let mut active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.remove(&request_id)
        };
        if let Some(tok) = token {
            Self::send_cancel(
                tok,
                self.tls_for_cancel.clone(),
                self.tls_hostname.clone(),
                self.tunnel_local_addr,
            )
            .await;
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        self.fetch_table_ddl(namespace, table).await
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.apply_read_only(read_only).await
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        self.list_databases_impl(ctx).await
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        self.switch_database_impl(database).await
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        let rows = self.fetch_processes_raw(ctx).await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, user, host, database, command, state, duration_ms, info)| {
                    ServerProcessEntry {
                        id,
                        user,
                        host,
                        database,
                        command,
                        state,
                        duration_ms,
                        info,
                    }
                },
            )
            .collect())
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        self.kill_process_impl(ctx, process_id).await
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.flavor == PgFlavor::CockroachDb {
            let (client, _) = self.ensure_client().await?;
            let rows = client
                .query(
                    "SELECT node_id::text, COALESCE(component, ''), COALESCE(field, ''), COALESCE(value, '') \
                     FROM crdb_internal.node_runtime_info \
                     LIMIT 50",
                    &[],
                )
                .await
                .unwrap_or_default();
            let mut metrics = Vec::with_capacity(rows.len());
            for row in rows {
                let node_id: String = row.try_get(0).unwrap_or_default();
                let comp: String = row.try_get(1).unwrap_or_default();
                let field: String = row.try_get(2).unwrap_or_default();
                let val: String = row.try_get(3).unwrap_or_default();
                if field.is_empty() {
                    continue;
                }
                metrics.push(ServerMetricItem {
                    key: format!("node_{node_id}_{field}"),
                    label: format!("Node {node_id} {comp} {field}").trim().to_string(),
                    value: val,
                    unit: None,
                    category: "cluster".to_string(),
                });
            }
            return Ok(ServerMetricsSnapshot {
                engine: EngineId::CockroachDb,
                summary: format!("CockroachDB ({} runtime metrics)", metrics.len()),
                metrics,
                collected_at_ms: now_epoch_ms(),
            });
        }
        if self.flavor == PgFlavor::Redshift {
            let (client, _) = self.ensure_client().await?;
            let row_opt = client
                .query_opt(
                    "SELECT COALESCE(SUM(used), 0)::bigint, \
                            COALESCE(SUM(capacity), 0)::bigint, \
                            COUNT(DISTINCT slice)::bigint \
                     FROM stv_partitions",
                    &[],
                )
                .await
                .ok()
                .flatten();
            let mut metrics = Vec::new();
            if let Some(row) = row_opt {
                let used_mb: i64 = row.try_get(0).unwrap_or(0);
                let cap_mb: i64 = row.try_get(1).unwrap_or(0);
                let slices: i64 = row.try_get(2).unwrap_or(0);
                metrics.push(ServerMetricItem {
                    key: "disk_used_mb".to_string(),
                    label: "Cluster Disk Used".to_string(),
                    value: used_mb.to_string(),
                    unit: Some("MiB".to_string()),
                    category: "storage".to_string(),
                });
                metrics.push(ServerMetricItem {
                    key: "disk_capacity_mb".to_string(),
                    label: "Cluster Disk Capacity".to_string(),
                    value: cap_mb.to_string(),
                    unit: Some("MiB".to_string()),
                    category: "storage".to_string(),
                });
                metrics.push(ServerMetricItem {
                    key: "slices".to_string(),
                    label: "Compute Slices".to_string(),
                    value: slices.to_string(),
                    unit: None,
                    category: "cluster".to_string(),
                });
            }
            return Ok(ServerMetricsSnapshot {
                engine: EngineId::Redshift,
                summary: "Amazon Redshift Cluster Metrics".to_string(),
                metrics,
                collected_at_ms: now_epoch_ms(),
            });
        }

        let raw = self.fetch_pg_metrics_raw(ctx).await?;
        let total_blks = raw.blks_hit.saturating_add(raw.blks_read);
        let cache_hit_pct = if total_blks > 0 {
            (raw.blks_hit as f64 / total_blks as f64) * 100.0
        } else {
            100.0
        };
        let size_mb = raw.database_size_bytes.max(0) as f64 / (1024.0 * 1024.0);

        let metrics = vec![
            ServerMetricItem {
                key: "database_size_mb".to_string(),
                label: "Database Size".to_string(),
                value: format!("{size_mb:.2}"),
                unit: Some("MiB".to_string()),
                category: "storage".to_string(),
            },
            ServerMetricItem {
                key: "active_connections".to_string(),
                label: "Active Connections".to_string(),
                value: format!("{} / {}", raw.num_backends, raw.max_connections),
                unit: None,
                category: "connections".to_string(),
            },
            ServerMetricItem {
                key: "cache_hit_ratio".to_string(),
                label: "Buffer Cache Hit Ratio".to_string(),
                value: format!("{cache_hit_pct:.2}"),
                unit: Some("%".to_string()),
                category: "cache".to_string(),
            },
            ServerMetricItem {
                key: "xact_commit".to_string(),
                label: "Committed Transactions".to_string(),
                value: raw.xact_commit.to_string(),
                unit: None,
                category: "throughput".to_string(),
            },
            ServerMetricItem {
                key: "xact_rollback".to_string(),
                label: "Rolled-Back Transactions".to_string(),
                value: raw.xact_rollback.to_string(),
                unit: None,
                category: "throughput".to_string(),
            },
            ServerMetricItem {
                key: "deadlocks".to_string(),
                label: "Deadlocks".to_string(),
                value: raw.deadlocks.to_string(),
                unit: None,
                category: "health".to_string(),
            },
        ];

        Ok(ServerMetricsSnapshot {
            engine: EngineId::Postgres,
            summary: format!(
                "PostgreSQL `{}` ({size_mb:.2} MiB, {}/{} conns, {cache_hit_pct:.1}% hit)",
                raw.database, raw.num_backends, raw.max_connections
            ),
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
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
        let cleaned = crate::strip_leading_explain_prefix(sql);
        if analyze && (self.is_read_only() || ctx.read_only) {
            ensure_pg_read_only_safe(cleaned)?;
        }
        match self.flavor {
            PgFlavor::Postgres => {
                let raw_json = self.fetch_explain_json_raw(ctx, sql, analyze).await?;
                parse_postgres_explain_json(&raw_json, analyze)
            }
            PgFlavor::CockroachDb => {
                let explain_sql = if analyze {
                    format!("EXPLAIN ANALYZE (VERBOSE) {cleaned}")
                } else {
                    format!("EXPLAIN (VERBOSE) {cleaned}")
                };
                let (client, _) = self.ensure_client().await?;
                let rows = client
                    .query(&explain_sql, &[])
                    .await
                    .map_err(map_pg_error)?;
                let mut lines = Vec::with_capacity(rows.len());
                for row in rows {
                    let cell: RawTextCell = row.try_get(0).map_err(map_pg_error)?;
                    lines.push(cell.0);
                }
                Ok(parse_text_explain_plan(
                    &lines.join("\n"),
                    EngineId::CockroachDb,
                    SqlDialect::Postgres,
                    analyze,
                ))
            }
            PgFlavor::Redshift => {
                // Amazon Redshift only supports non-executing `EXPLAIN` (no `EXPLAIN ANALYZE`).
                let explain_sql = format!("EXPLAIN {cleaned}");
                let (client, _) = self.ensure_client().await?;
                let rows = client
                    .query(&explain_sql, &[])
                    .await
                    .map_err(map_pg_error)?;
                let mut lines = Vec::with_capacity(rows.len());
                for row in rows {
                    let cell: RawTextCell = row.try_get(0).map_err(map_pg_error)?;
                    lines.push(cell.0);
                }
                Ok(parse_text_explain_plan(
                    &lines.join("\n"),
                    EngineId::Redshift,
                    SqlDialect::Postgres,
                    false,
                ))
            }
        }
    }

    async fn get_table_info(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<TableInfoSummary> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let (client, _) = self.ensure_client().await?;
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("public");
        let qualified = format!("{}.{}", quote_pg_ident(schema_name), quote_pg_ident(table));
        let ddl = self.fetch_table_ddl(Some(schema_name), table).await.ok();

        let exact_row_count = client
            .query_one(&format!("SELECT COUNT(*) FROM {qualified}"), &[])
            .await
            .ok()
            .and_then(|r| r.try_get::<_, i64>(0).ok())
            .and_then(|v| u64::try_from(v).ok());

        match self.flavor {
            PgFlavor::Postgres => {
                let meta_row = client
                    .query_opt(
                        "SELECT c.relkind::text, \
                                pg_relation_size(c.oid)::bigint, \
                                pg_indexes_size(c.oid)::bigint, \
                                pg_total_relation_size(c.oid)::bigint, \
                                obj_description(c.oid, 'pg_class') \
                         FROM pg_class c \
                         JOIN pg_namespace ns ON ns.oid = c.relnamespace \
                         WHERE ns.nspname = $1 AND c.relname = $2 \
                         LIMIT 1",
                        &[&schema_name, &table],
                    )
                    .await
                    .map_err(map_pg_error)?;
                let Some(row) = meta_row else {
                    return Err(CairnError::not_found(format!(
                        "PostgreSQL relation `{schema_name}.{table}` not found"
                    )));
                };
                let relkind: String = row.try_get(0).unwrap_or_else(|_| "r".to_string());
                let table_type = match relkind.as_str() {
                    "v" => "view",
                    "m" => "materialized_view",
                    "f" => "foreign_table",
                    _ => "table",
                }
                .to_string();
                let data_size_bytes = row
                    .try_get::<_, i64>(1)
                    .ok()
                    .and_then(|v| u64::try_from(v).ok());
                let index_size_bytes = row
                    .try_get::<_, i64>(2)
                    .ok()
                    .and_then(|v| u64::try_from(v).ok());
                let total_size_bytes = row
                    .try_get::<_, i64>(3)
                    .ok()
                    .and_then(|v| u64::try_from(v).ok());
                let comment: Option<String> = row.try_get(4).ok().flatten();

                Ok(TableInfoSummary {
                    table_name: table.to_string(),
                    namespace: Some(schema_name.to_string()),
                    table_type,
                    exact_row_count,
                    data_size_bytes,
                    index_size_bytes,
                    total_size_bytes,
                    engine_name: Some("PostgreSQL".to_string()),
                    collation: None,
                    comment,
                    parent_table: None,
                    ddl,
                })
            }
            PgFlavor::CockroachDb => {
                let exists_row = client
                    .query_opt(
                        "SELECT table_type FROM information_schema.tables \
                         WHERE table_schema = $1 AND table_name = $2 LIMIT 1",
                        &[&schema_name, &table],
                    )
                    .await
                    .map_err(map_pg_error)?;
                let Some(row) = exists_row else {
                    return Err(CairnError::not_found(format!(
                        "CockroachDB relation `{schema_name}.{table}` not found"
                    )));
                };
                let raw_type: String = row.try_get(0).unwrap_or_else(|_| "BASE TABLE".to_string());
                let table_type = if raw_type.to_ascii_uppercase().contains("VIEW") {
                    "view".to_string()
                } else {
                    "table".to_string()
                };
                Ok(TableInfoSummary {
                    table_name: table.to_string(),
                    namespace: Some(schema_name.to_string()),
                    table_type,
                    exact_row_count,
                    data_size_bytes: None,
                    index_size_bytes: None,
                    total_size_bytes: None,
                    engine_name: Some("CockroachDB".to_string()),
                    collation: None,
                    comment: None,
                    parent_table: None,
                    ddl,
                })
            }
            PgFlavor::Redshift => {
                let exists_row = client
                    .query_opt(
                        "SELECT table_type FROM information_schema.tables \
                         WHERE table_schema = $1 AND table_name = $2 LIMIT 1",
                        &[&schema_name, &table],
                    )
                    .await
                    .map_err(map_pg_error)?;
                let Some(row) = exists_row else {
                    return Err(CairnError::not_found(format!(
                        "Amazon Redshift relation `{schema_name}.{table}` not found"
                    )));
                };
                let raw_type: String = row.try_get(0).unwrap_or_else(|_| "BASE TABLE".to_string());
                let table_type = if raw_type.to_ascii_uppercase().contains("VIEW") {
                    "view".to_string()
                } else {
                    "table".to_string()
                };
                let size_bytes = client
                    .query_opt(
                        "SELECT size::bigint FROM svv_table_info WHERE schema = $1 AND \"table\" = $2 LIMIT 1",
                        &[&schema_name, &table],
                    )
                    .await
                    .ok()
                    .flatten()
                    .and_then(|r| r.try_get::<_, i64>(0).ok())
                    .and_then(|mb| u64::try_from(mb).ok())
                    .map(|mb| mb.saturating_mul(1024 * 1024));

                Ok(TableInfoSummary {
                    table_name: table.to_string(),
                    namespace: Some(schema_name.to_string()),
                    table_type,
                    exact_row_count,
                    data_size_bytes: size_bytes,
                    index_size_bytes: None,
                    total_size_bytes: size_bytes,
                    engine_name: Some("Amazon Redshift".to_string()),
                    collation: None,
                    comment: None,
                    parent_table: None,
                    ddl,
                })
            }
        }
    }
}

async fn introspect_cockroach_schema(client: &Client) -> CairnResult<RelationalSchema> {
    let table_rows = client
        .query(
            "SELECT table_schema, table_name, table_type \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'crdb_internal', 'pg_extension') \
               AND table_schema NOT LIKE 'pg_toast%' \
             ORDER BY table_schema, table_name",
            &[],
        )
        .await
        .map_err(map_pg_error)?;

    let col_rows = client
        .query(
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, column_default \
             FROM information_schema.columns \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'crdb_internal', 'pg_extension') \
               AND table_schema NOT LIKE 'pg_toast%' \
             ORDER BY table_schema, table_name, ordinal_position",
            &[],
        )
        .await
        .map_err(map_pg_error)?;

    let pk_rows = client
        .query(
            "SELECT kcu.table_schema, kcu.table_name, kcu.column_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu \
               ON tc.constraint_name = kcu.constraint_name \
              AND tc.table_schema = kcu.table_schema \
              AND tc.table_name = kcu.table_name \
             WHERE tc.constraint_type = 'PRIMARY KEY' \
               AND tc.table_schema NOT IN ('pg_catalog', 'information_schema', 'crdb_internal', 'pg_extension')",
            &[],
        )
        .await
        .unwrap_or_default();

    let fk_rows = client
        .query(
            "SELECT kcu.table_schema, kcu.table_name, kcu.constraint_name, \
                    r_kcu.table_schema, r_kcu.table_name, kcu.column_name, r_kcu.column_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu \
               ON tc.constraint_name = kcu.constraint_name \
              AND tc.table_schema = kcu.table_schema \
              AND tc.table_name = kcu.table_name \
             JOIN information_schema.referential_constraints rc \
               ON rc.constraint_name = tc.constraint_name \
              AND rc.constraint_schema = tc.table_schema \
             JOIN information_schema.key_column_usage r_kcu \
               ON r_kcu.constraint_name = rc.unique_constraint_name \
              AND r_kcu.constraint_schema = rc.unique_constraint_schema \
              AND r_kcu.ordinal_position = kcu.position_in_unique_constraint \
             WHERE tc.constraint_type = 'FOREIGN KEY' \
               AND tc.table_schema NOT IN ('pg_catalog', 'information_schema', 'crdb_internal', 'pg_extension') \
             ORDER BY kcu.table_schema, kcu.table_name, kcu.constraint_name, kcu.ordinal_position",
            &[],
        )
        .await
        .unwrap_or_default();

    build_info_schema_relational(table_rows, col_rows, pk_rows, fk_rows)
}

async fn introspect_redshift_schema(client: &Client) -> CairnResult<RelationalSchema> {
    let table_rows = match client
        .query(
            "SELECT table_schema, table_name, table_type \
             FROM svv_tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
             ORDER BY table_schema, table_name",
            &[],
        )
        .await
    {
        Ok(rows) => rows,
        Err(_) => client
            .query(
                "SELECT table_schema, table_name, table_type \
                 FROM information_schema.tables \
                 WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
                 ORDER BY table_schema, table_name",
                &[],
            )
            .await
            .map_err(map_pg_error)?,
    };

    let col_rows = match client
        .query(
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, column_default \
             FROM svv_columns \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
             ORDER BY table_schema, table_name, ordinal_position",
            &[],
        )
        .await
    {
        Ok(rows) => rows,
        Err(_) => client
            .query(
                "SELECT table_schema, table_name, column_name, data_type, is_nullable, column_default \
                 FROM information_schema.columns \
                 WHERE table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
                 ORDER BY table_schema, table_name, ordinal_position",
                &[],
            )
            .await
            .map_err(map_pg_error)?,
    };

    let pk_rows = client
        .query(
            "SELECT kcu.table_schema, kcu.table_name, kcu.column_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu \
               ON tc.constraint_name = kcu.constraint_name \
              AND tc.table_schema = kcu.table_schema \
              AND tc.table_name = kcu.table_name \
             WHERE tc.constraint_type = 'PRIMARY KEY' \
               AND tc.table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal')",
            &[],
        )
        .await
        .unwrap_or_default();

    let fk_rows = client
        .query(
            "SELECT kcu.table_schema, kcu.table_name, kcu.constraint_name, \
                    r_kcu.table_schema, r_kcu.table_name, kcu.column_name, r_kcu.column_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu \
               ON tc.constraint_name = kcu.constraint_name \
              AND tc.table_schema = kcu.table_schema \
              AND tc.table_name = kcu.table_name \
             JOIN information_schema.referential_constraints rc \
               ON rc.constraint_name = tc.constraint_name \
              AND rc.constraint_schema = tc.table_schema \
             JOIN information_schema.key_column_usage r_kcu \
               ON r_kcu.constraint_name = rc.unique_constraint_name \
              AND r_kcu.constraint_schema = rc.unique_constraint_schema \
              AND r_kcu.ordinal_position = kcu.position_in_unique_constraint \
             WHERE tc.constraint_type = 'FOREIGN KEY' \
               AND tc.table_schema NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
             ORDER BY kcu.table_schema, kcu.table_name, kcu.constraint_name, kcu.ordinal_position",
            &[],
        )
        .await
        .unwrap_or_default();

    build_info_schema_relational(table_rows, col_rows, pk_rows, fk_rows)
}

fn build_info_schema_relational(
    table_rows: Vec<Row>,
    col_rows: Vec<Row>,
    pk_rows: Vec<Row>,
    fk_rows: Vec<Row>,
) -> CairnResult<RelationalSchema> {
    let mut pk_set: HashMap<(String, String), Vec<String>> = HashMap::new();
    for r in pk_rows {
        let ns: String = r.try_get(0).unwrap_or_default();
        let tbl: String = r.try_get(1).unwrap_or_default();
        let col: String = r.try_get(2).unwrap_or_default();
        pk_set.entry((ns, tbl)).or_default().push(col);
    }

    let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
    for r in col_rows {
        let ns: String = r.try_get(0).map_err(map_pg_error)?;
        let tbl: String = r.try_get(1).map_err(map_pg_error)?;
        let cname: String = r.try_get(2).map_err(map_pg_error)?;
        let dtype: String = r.try_get(3).map_err(map_pg_error)?;
        let is_null: String = r.try_get(4).unwrap_or_else(|_| "YES".to_string());
        let default_expr: Option<String> = r.try_get(5).ok().flatten();
        let key = (ns, tbl);
        let is_primary_key = pk_set
            .get(&key)
            .is_some_and(|pks| pks.iter().any(|p| p == &cname));
        cols_by_table.entry(key).or_default().push(ColumnMeta {
            name: cname,
            data_type: dtype,
            nullable: is_null.eq_ignore_ascii_case("YES"),
            is_primary_key,
            default_expr,
        });
    }

    let mut fk_by_table: FkGroupMap = HashMap::new();
    for r in fk_rows {
        let ns: String = r.try_get(0).unwrap_or_default();
        let tbl: String = r.try_get(1).unwrap_or_default();
        let con_name: String = r.try_get(2).unwrap_or_default();
        let ref_ns: String = r.try_get(3).unwrap_or_default();
        let ref_tbl: String = r.try_get(4).unwrap_or_default();
        let src_col: String = r.try_get(5).unwrap_or_default();
        let ref_col: String = r.try_get(6).unwrap_or_default();
        let qualified_ref = if ref_ns == ns {
            ref_tbl
        } else {
            format!("{ref_ns}.{ref_tbl}")
        };
        let entry = fk_by_table
            .entry((ns, tbl))
            .or_default()
            .entry(con_name)
            .or_insert_with(|| (qualified_ref, Vec::new(), Vec::new()));
        entry.1.push(src_col);
        entry.2.push(ref_col);
    }

    let mut namespaces_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
    for r in table_rows {
        let ns: String = r.try_get(0).map_err(map_pg_error)?;
        let tbl: String = r.try_get(1).map_err(map_pg_error)?;
        let raw_type: String = r.try_get(2).unwrap_or_else(|_| "BASE TABLE".to_string());
        let key = (ns.clone(), tbl.clone());
        let columns = cols_by_table.remove(&key).unwrap_or_default();
        let foreign_keys: Vec<ForeignKeyMeta> = fk_by_table
            .remove(&key)
            .map(|m| {
                m.into_iter()
                    .map(
                        |(name, (referenced_table, columns, referenced_columns))| ForeignKeyMeta {
                            name,
                            columns,
                            referenced_table,
                            referenced_columns,
                        },
                    )
                    .collect()
            })
            .unwrap_or_default();

        let kind = if raw_type.to_ascii_uppercase().contains("VIEW") {
            "view".to_string()
        } else {
            "table".to_string()
        };

        namespaces_map.entry(ns).or_default().push(TableMeta {
            name: tbl,
            kind,
            columns,
            indexes: Vec::new(),
            foreign_keys,
            parent_table: None,
        });
    }

    let mut namespaces: Vec<SchemaNamespace> = namespaces_map
        .into_iter()
        .map(|(name, tables)| SchemaNamespace { name, tables })
        .collect();
    namespaces.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(RelationalSchema { namespaces })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pg_tx_classifier_handles_abort_multiline_savepoints_and_and_chain() {
        let in_tx = AtomicBool::new(false);

        // Start transaction (including multiline and nested comments)
        update_tx_state_from_sql(&in_tx, "/* outer /* inner */ */ START\nTRANSACTION;");
        assert!(in_tx.load(Ordering::SeqCst));

        // Multiline / comment-separated ROLLBACK TO SAVEPOINT MUST keep transaction open
        update_tx_state_from_sql(&in_tx, "ROLLBACK\nTO SAVEPOINT sp1;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "ROLLBACK WORK /* keep */ TO\nSAVEPOINT sp2;");
        assert!(in_tx.load(Ordering::SeqCst));

        // COMMIT AND CHAIN / ROLLBACK AND CHAIN / ABORT AND CHAIN keep transaction open
        update_tx_state_from_sql(&in_tx, "COMMIT AND CHAIN;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "COMMIT WORK\nAND\nCHAIN;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "ROLLBACK TRANSACTION AND CHAIN;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "ABORT AND CHAIN;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "END AND CHAIN;");
        assert!(in_tx.load(Ordering::SeqCst));

        // ABORT closes transaction
        update_tx_state_from_sql(&in_tx, "ABORT;");
        assert!(!in_tx.load(Ordering::SeqCst));

        // COMMIT AND NO CHAIN / ROLLBACK AND NO CHAIN close transaction
        update_tx_state_from_sql(&in_tx, "BEGIN;");
        assert!(in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "COMMIT AND NO CHAIN;");
        assert!(!in_tx.load(Ordering::SeqCst));

        update_tx_state_from_sql(&in_tx, "BEGIN;");
        update_tx_state_from_sql(&in_tx, "ROLLBACK AND NO CHAIN;");
        assert!(!in_tx.load(Ordering::SeqCst));

        // Comment containing ` TO ` must NOT prevent ROLLBACK from ending transaction
        update_tx_state_from_sql(&in_tx, "BEGIN;");
        update_tx_state_from_sql(&in_tx, "ROLLBACK; -- note to self");
        assert!(!in_tx.load(Ordering::SeqCst));

        // Multi-statement sequence tracks final state accurately
        update_tx_state_from_sql(&in_tx, "BEGIN; SELECT 1; COMMIT;");
        assert!(!in_tx.load(Ordering::SeqCst));
        update_tx_state_from_sql(&in_tx, "COMMIT; BEGIN;");
        assert!(in_tx.load(Ordering::SeqCst));
    }
}
