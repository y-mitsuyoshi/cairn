//! MySQL / MariaDB / TiDB driver built on `mysql_async` (`default-rustls-ring`, Pure Rust TLS).
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`, zero OpenSSL, zero `brotli`).
//! - Shared wire protocol across MySQL, MariaDB, and TiDB with TiDB dialect awareness
//!   (`TiDB` server detection, `AUTO_RANDOM`, distributed `EXPLAIN ANALYZE` support).
//! - Optional `russh` SSH port-forwarding tunnel (retains CA chain validation over loopback tunnel).
//! - Pinned session connection (`AsyncMutex<Option<Conn>>`) preserving transaction atomicity
//!   (`BEGIN; ...; COMMIT;`), `USE db`, and session Read-Only state, plus separate control pool
//!   for server-side `KILL QUERY <connection_id>`.
//! - Zero extra `SELECT CONNECTION_ID()` round-trip (uses `Conn::id()` directly).
//! - Streaming row fetch via `ResultSet::stream` stopping immediately on cancellation or error,
//!   spilling 4,096-row Arrow `RecordBatch` chunks to `0600` disk files.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BinaryBuilder, Float64Builder, Int64Builder, StringBuilder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::driver::TableInfoSummary;
use cairn_core::{
    default_spill_dir, now_epoch_ms, parse_mysql_explain_json, parse_mysql_explain_tree,
    split_statements, ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnMeta,
    ColumnSummary, ConnectionConfig, CredentialProvider, DataSourceDriver, EngineId,
    ExecutionContext, ExplainPlanResult, ForeignKeyMeta, HealthStatus, IndexMeta, Paradigm,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString,
    ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, StatementKind,
    TableMeta,
};
use futures_util::TryStreamExt;
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::Queryable;
use mysql_async::{
    ClientIdentity, Conn, OptsBuilder, Pool, PoolConstraints, PoolOpts, Row, SslOpts, Value,
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::cloud_iam::{resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions};
use crate::ssh::{SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT};
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
const STREAM_BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;

fn estimate_mysql_row_bytes(vals: &[Value]) -> usize {
    let mut total = 32usize.saturating_add(vals.len().saturating_mul(16));
    for val in vals {
        if let Value::Bytes(bytes) = val {
            total = total.saturating_add(bytes.len());
        }
    }
    total
}
/// MySQL binary character set ID (`charsetnr == 63`), distinguishing `BINARY`/`VARBINARY`/`BLOB`
/// from UTF-8 text columns using a `*_bin` collation.
const MYSQL_BINARY_CHARSET_ID: u16 = 63;

type TableKey = (String, String);
type MysqlColRow = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
);
type MysqlFkRow = (String, String, String, String, String, String, String);
type FkGroupMap = HashMap<TableKey, BTreeMap<String, (String, Vec<String>, Vec<String>)>>;
type MysqlProcessRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<u64>,
    Option<String>,
    Option<String>,
);

/// SQL statement applied on MySQL/MariaDB/TiDB session init when Read-Only mode is enabled.
pub const MYSQL_READ_ONLY_SQL: &str = "SET SESSION TRANSACTION READ ONLY";
/// SQL statement applied when dynamically disabling Read-Only mode on a session.
pub const MYSQL_READ_WRITE_SQL: &str = "SET SESSION TRANSACTION READ WRITE";

/// Detect whether a MySQL-protocol server version string identifies TiDB or MariaDB.
pub fn classify_mysql_engine_from_version(requested: EngineId, server_version: &str) -> EngineId {
    let lower = server_version.to_ascii_lowercase();
    if lower.contains("tidb") {
        EngineId::TiDb
    } else if lower.contains("mariadb") {
        EngineId::MariaDb
    } else {
        requested
    }
}

/// TiDB-specific dialect metadata & helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TidbCapabilities {
    pub supports_auto_random: bool,
    pub supports_distributed_explain_analyze: bool,
    pub supports_region_inspection: bool,
}

impl TidbCapabilities {
    pub fn for_engine(engine: EngineId) -> Option<Self> {
        if engine == EngineId::TiDb {
            Some(Self {
                supports_auto_random: true,
                supports_distributed_explain_analyze: true,
                supports_region_inspection: true,
            })
        } else {
            None
        }
    }
}

/// Connection parameters for MySQL / MariaDB / TiDB.
#[derive(Clone)]
pub struct MysqlConnectOptions {
    pub engine: EngineId,
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub username: String,
    pub password: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
}

impl fmt::Debug for MysqlConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MysqlConnectOptions")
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

impl MysqlConnectOptions {
    /// Resolve short-lived Cloud IAM password (`AwsRdsIam`, `GcpCloudSqlIam`, `AzureEntra*`)
    /// from `config` + `CredentialProvider` and inject it into `self.password`.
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

fn quote_mysql_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

/// Returns `true` when a `mysql_async::Error` indicates the underlying connection is dead
/// or wire-desynchronized and must be discarded from the pinned `session_conn` slot.
pub fn is_mysql_conn_broken(err: &mysql_async::Error) -> bool {
    match err {
        mysql_async::Error::Io(_) | mysql_async::Error::Driver(_) => true,
        mysql_async::Error::Server(srv) => matches!(
            srv.code,
            // 1053 = ER_SERVER_SHUTDOWN, 1927 = ER_CONNECTION_KILLED,
            // 2006 = CR_SERVER_GONE_ERROR, 2013 = CR_SERVER_LOST,
            // 4031 = ER_CLIENT_INTERACTION_TIMEOUT
            1053 | 1927 | 2006 | 2013 | 4031
        ),
        mysql_async::Error::Url(_) | mysql_async::Error::Other(_) => false,
    }
}

/// Extract the target database name from a MySQL `USE <db>` statement (if any) so
/// `MysqlDriver` keeps `active_database` synchronized with user-executed `USE` statements.
pub fn extract_mysql_use_database(sql: &str) -> Option<String> {
    let mut s = sql.trim();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            if rest.is_empty()
                || rest
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_whitespace() || b.is_ascii_control())
            {
                s = rest
                    .split_once('\n')
                    .map(|(_, tail)| tail)
                    .unwrap_or("")
                    .trim_start();
                continue;
            }
        }
        if let Some(rest) = s.strip_prefix('#') {
            s = rest
                .split_once('\n')
                .map(|(_, tail)| tail)
                .unwrap_or("")
                .trim_start();
            continue;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            if let Some((_, tail)) = rest.split_once("*/") {
                s = tail.trim_start();
                continue;
            }
            return None;
        }
        break;
    }

    if !s
        .as_bytes()
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"USE"))
    {
        return None;
    }
    let after_use = &s[3..];
    if !after_use.starts_with(|c: char| c.is_ascii_whitespace()) {
        return None;
    }
    let rest = after_use.trim().trim_end_matches(';').trim();
    if rest.is_empty() {
        return None;
    }
    if let Some(inner) = rest.strip_prefix('`').and_then(|r| r.strip_suffix('`')) {
        let unescaped = inner.replace("``", "`");
        return (!unescaped.trim().is_empty()).then_some(unescaped);
    }
    if let Some(inner) = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        let unescaped = inner.replace("\"\"", "\"");
        return (!unescaped.trim().is_empty()).then_some(unescaped);
    }
    let ident = rest.split_whitespace().next().unwrap_or("").trim();
    if ident.is_empty() {
        None
    } else {
        Some(ident.to_string())
    }
}

/// Classify how a SQL batch changes MySQL/MariaDB/TiDB explicit transaction state.
///
/// Returns:
/// - `Some(true)` if the batch ends with an open explicit transaction (`BEGIN`, `START TRANSACTION`),
/// - `Some(false)` if the batch ends by closing a transaction (`COMMIT`, `ROLLBACK` excluding
///   `ROLLBACK TO [SAVEPOINT]`, or DDL which causes an implicit commit in MySQL),
/// - `None` if the batch does not alter explicit transaction boundaries.
pub fn detect_mysql_tx_transition(sql: &str) -> Option<bool> {
    let stmts = split_statements(sql, SqlDialect::Mysql);
    let mut state: Option<bool> = None;
    for stmt in &stmts {
        let Some(kw) = stmt.first_keyword.as_deref() else {
            continue;
        };
        let upper = kw.to_ascii_uppercase();
        if upper == "BEGIN" {
            state = Some(true);
        } else if upper == "START" {
            let is_start_tx = stmt.raw_slice.split_whitespace().skip(1).any(|tok| {
                tok.trim_end_matches(';')
                    .eq_ignore_ascii_case("TRANSACTION")
            });
            if is_start_tx {
                state = Some(true);
            }
        } else if upper == "COMMIT" {
            state = Some(false);
        } else if upper == "ROLLBACK" {
            let is_savepoint_rollback = stmt
                .raw_slice
                .split_whitespace()
                .skip(1)
                .any(|tok| tok.eq_ignore_ascii_case("TO"));
            if !is_savepoint_rollback {
                state = Some(false);
            }
        } else if matches!(
            upper.as_str(),
            "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" | "LOCK"
        ) && state == Some(true)
        {
            // MySQL DDL triggers an implicit commit.
            state = Some(false);
        }
    }
    state
}

fn ensure_mysql_read_only_safe(sql: &str) -> CairnResult<()> {
    let stmts = split_statements(sql, SqlDialect::Mysql);
    if stmts.iter().any(|s| s.kind != StatementKind::Read) {
        return Err(CairnError::read_only_violation(
            "MySQL/MariaDB/TiDB Read-Only mode blocks write, DDL, session-mutating, and transaction-control statements",
        ));
    }
    Ok(())
}

/// Build validated `mysql_async::SslOpts` from `TlsConfig`.
///
/// When connecting over an SSH loopback tunnel (`tunnel_target_host = Some(real_host)`),
/// certificate chain AND hostname verification remain strictly enforced against `real_host`
/// via `with_danger_tls_hostname_override` (matching PostgreSQL SNI verification) unless
/// `tls.accept_invalid_certs` is explicitly enabled.
pub fn build_mysql_ssl_opts(
    tls: &TlsConfig,
    tunnel_target_host: Option<&str>,
) -> CairnResult<SslOpts> {
    let mut ssl = SslOpts::default().with_danger_accept_invalid_certs(tls.accept_invalid_certs);
    if let Some(real_host) = tunnel_target_host {
        if !tls.accept_invalid_certs {
            let trimmed = crate::strip_ipv6_brackets(real_host);
            if trimmed.is_empty() {
                return Err(CairnError::tls(
                    "MySQL TLS over SSH tunnel requires a non-empty target hostname",
                ));
            }
            ssl = ssl.with_danger_tls_hostname_override(Some(trimmed.to_string()));
        }
    }
    if let Some(ca_pem) = &tls.ca_cert_pem {
        if !ca_pem.contains("BEGIN CERTIFICATE") {
            return Err(CairnError::tls(
                "custom MySQL CA PEM contained no CERTIFICATE blocks",
            ));
        }
        ssl = ssl.with_root_certs(vec![ca_pem.as_bytes().to_vec().into()]);
    }
    match (&tls.client_cert_pem, &tls.client_key_pem) {
        (Some(cert_pem), Some(key_pem)) => {
            let identity = ClientIdentity::new(
                cert_pem.as_bytes().to_vec().into(),
                key_pem.expose().as_bytes().to_vec().into(),
            );
            ssl = ssl.with_client_identity(Some(identity));
        }
        (None, None) => {}
        _ => {
            return Err(CairnError::tls(
                "mTLS requires both client_cert_pem and client_key_pem",
            ));
        }
    }
    Ok(ssl)
}

/// Pure-Rust async MySQL / MariaDB / TiDB driver.
pub struct MysqlDriver {
    engine: EngineId,
    pool: Pool,
    session_conn: AsyncMutex<Option<Conn>>,
    in_transaction: AtomicBool,
    active_database: RwLock<Option<String>>,
    active_conn_ids: Arc<Mutex<HashMap<Uuid, u64>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl MysqlDriver {
    /// Connect to MySQL / MariaDB / TiDB directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: MysqlConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let via_ssh = tunnel.is_some();
        let clean_host = crate::strip_ipv6_brackets(&opts.host);
        let host_display = crate::format_host_port(&opts.host, opts.port);
        let (effective_host, effective_port) = match &tunnel {
            Some(t) => ("127.0.0.1".to_string(), t.local_addr().port()),
            None => (clean_host.to_string(), opts.port),
        };
        let connect_timeout = opts
            .connect_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT);

        let pw_zero = opts
            .password
            .as_ref()
            .map(|p| Zeroizing::new(p.expose().to_string()));
        let mut builder = OptsBuilder::default()
            .ip_or_hostname(effective_host)
            .tcp_port(effective_port)
            .user(Some(opts.username.clone()))
            .pass(pw_zero.as_deref().map(String::as_str))
            .db_name(opts.database.clone());

        if opts.tls.enabled {
            let tunnel_target = via_ssh.then_some(clean_host);
            let ssl = build_mysql_ssl_opts(&opts.tls, tunnel_target)?;
            builder = builder.ssl_opts(ssl);
        }

        // Desktop-appropriate pool cap: 0 idle min, 4 max control/introspection connections,
        // and 60s idle eviction (prevents default 10-min/100-max socket & TLS memory bloat).
        let mut pool_opts = PoolOpts::default()
            .with_inactive_connection_ttl(Duration::from_secs(60))
            .with_ttl_check_interval(Duration::from_secs(30));
        if let Some(constraints) = PoolConstraints::new(0, 4) {
            pool_opts = pool_opts.with_constraints(constraints);
        }
        builder = builder.pool_opts(pool_opts);

        let pool = Pool::new(builder);
        let mut conn = tokio::time::timeout(connect_timeout, pool.get_conn())
            .await
            .map_err(|_| {
                CairnError::timeout(format!(
                    "MySQL connection to {host_display} timed out after {}s",
                    connect_timeout.as_secs()
                ))
            })?
            .map_err(map_mysql_error)?;
        let version: String =
            tokio::time::timeout(connect_timeout, conn.query_first("SELECT VERSION()"))
                .await
                .map_err(|_| CairnError::timeout("MySQL version handshake timed out"))?
                .map_err(map_mysql_error)?
                .unwrap_or_default();

        if opts.read_only {
            tokio::time::timeout(connect_timeout, conn.query_drop(MYSQL_READ_ONLY_SQL))
                .await
                .map_err(|_| CairnError::timeout("MySQL read-only initialization timed out"))?
                .map_err(map_mysql_error)?;
        }

        let detected_engine = classify_mysql_engine_from_version(opts.engine, &version);

        Ok(Self {
            engine: detected_engine,
            pool,
            session_conn: AsyncMutex::new(Some(conn)),
            in_transaction: AtomicBool::new(false),
            active_database: RwLock::new(opts.database.filter(|d| !d.trim().is_empty())),
            active_conn_ids: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        })
    }

    /// Resolve Cloud IAM credentials (`AwsRdsIam`, `GcpCloudSqlIam`, `AzureEntra*`) into `opts`
    /// and connect to MySQL / MariaDB / TiDB.
    pub async fn connect_with_cloud_iam(
        mut opts: MysqlConnectOptions,
        config: &ConnectionConfig,
        creds: &dyn CredentialProvider,
        runtime: &CloudIamRuntimeOptions,
        tunnel: Option<SshTunnelHandle>,
        cancel: &CancellationToken,
    ) -> CairnResult<Self> {
        let _ = opts.apply_cloud_iam(config, creds, runtime, cancel).await?;
        Self::connect(opts, tunnel).await
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn is_in_transaction(&self) -> bool {
        self.in_transaction.load(Ordering::SeqCst)
    }

    pub fn active_database(&self) -> Option<String> {
        self.active_database
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn set_active_database(&self, db: Option<String>) {
        if let Ok(mut guard) = self.active_database.write() {
            *guard = db.filter(|d| !d.trim().is_empty());
        }
    }

    pub fn tidb_capabilities(&self) -> Option<TidbCapabilities> {
        TidbCapabilities::for_engine(self.engine)
    }

    async fn ensure_session_conn<'a>(
        &self,
        slot: &'a mut Option<Conn>,
    ) -> CairnResult<&'a mut Conn> {
        let mut conn_lost = slot.is_none();
        if let Some(conn) = slot.as_mut() {
            if conn.ping().await.is_err() {
                // Idle timeout or broken pipe on pinned session conn -> discard.
                *slot = None;
                conn_lost = true;
            }
        }
        if conn_lost && self.in_transaction.swap(false, Ordering::SeqCst) {
            // NEVER silently reconnect mid-transaction: server rolled back the previous
            // transaction and a fresh autocommit connection would silently commit writes.
            return Err(CairnError::network(
                "MySQL connection was lost during an active transaction; uncommitted changes were rolled back by the server. Start a new transaction with `BEGIN` before retrying.",
            ));
        }
        if slot.is_none() {
            let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
            if let Some(db) = self.active_database() {
                let use_sql = format!("USE {}", quote_mysql_ident(&db));
                conn.query_drop(use_sql).await.map_err(map_mysql_error)?;
            }
            if self.is_read_only() {
                conn.query_drop(MYSQL_READ_ONLY_SQL)
                    .await
                    .map_err(map_mysql_error)?;
            }
            *slot = Some(conn);
        }
        slot.as_mut()
            .ok_or_else(|| CairnError::internal("mysql session connection unavailable"))
    }

    /// Dynamically apply MySQL/MariaDB/TiDB session read-only mode on the pinned session connection.
    pub async fn apply_read_only(&self, read_only: bool) -> CairnResult<()> {
        let mut slot = self.session_conn.lock().await;
        let conn = self.ensure_session_conn(&mut slot).await?;
        let sql = if read_only {
            MYSQL_READ_ONLY_SQL
        } else {
            MYSQL_READ_WRITE_SQL
        };
        if let Err(err) = conn.query_drop(sql).await {
            if is_mysql_conn_broken(&err) {
                let _ = slot.take();
            }
            return Err(map_mysql_error(err));
        }
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    /// List databases visible to the connected MySQL/MariaDB/TiDB user (`SHOW DATABASES`).
    pub async fn list_databases_impl(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let mut dbs: Vec<String> = conn
            .query("SHOW DATABASES")
            .await
            .map_err(map_mysql_error)?;
        dbs.sort();
        Ok(dbs)
    }

    /// Switch the active database on the pinned session connection via `USE \`db\``.
    pub async fn switch_database_impl(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "MySQL database name cannot be empty",
            ));
        }
        let mut slot = self.session_conn.lock().await;
        let conn = self.ensure_session_conn(&mut slot).await?;
        let use_sql = format!("USE {}", quote_mysql_ident(trimmed));
        if let Err(err) = conn.query_drop(use_sql).await {
            if is_mysql_conn_broken(&err) {
                let _ = slot.take();
            }
            return Err(map_mysql_error(err));
        }
        self.set_active_database(Some(trimmed.to_string()));
        Ok(())
    }

    /// Query `SHOW FULL PROCESSLIST` returning raw process tuples:
    /// `(id, user, host, database, command, duration_ms, state, redacted_info)`.
    pub async fn fetch_processes_raw(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<Vec<MysqlProcessRow>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let rows: Vec<Row> = conn
            .query("SHOW FULL PROCESSLIST")
            .await
            .map_err(map_mysql_error)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let cell_opt = |idx: usize| -> Option<String> {
                match row.as_ref(idx) {
                    None | Some(Value::NULL) => None,
                    Some(v) => {
                        let s = format_mysql_value(v);
                        (!s.is_empty()).then_some(s)
                    }
                }
            };
            let id = cell_opt(0).unwrap_or_default();
            let user = cell_opt(1);
            let host = cell_opt(2);
            let db = cell_opt(3);
            let command = cell_opt(4);
            let duration_ms = cell_opt(5)
                .and_then(|s| s.parse::<u64>().ok())
                .map(|secs| secs.saturating_mul(1_000));
            let state = cell_opt(6);
            let info = cell_opt(7).map(|q| cairn_core::Redactor::redact(&q));
            out.push((id, user, host, db, command, duration_ms, state, info));
        }
        Ok(out)
    }

    /// Cancel an active MySQL/MariaDB/TiDB query on a server process via `KILL QUERY <id>`.
    pub async fn kill_process_impl(
        &self,
        ctx: &ExecutionContext,
        process_id: &str,
    ) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MySQL KILL QUERY is blocked in read-only mode",
            ));
        }
        let cid = process_id.trim().parse::<u64>().map_err(|_| {
            CairnError::invalid_input(format!("invalid MySQL process id `{process_id}`"))
        })?;
        let mut ctrl = self.pool.get_conn().await.map_err(map_mysql_error)?;
        ctrl.query_drop(format!("KILL QUERY {cid}"))
            .await
            .map_err(map_mysql_error)?;
        Ok(true)
    }

    /// Fetch `SHOW GLOBAL STATUS` metrics map for live diagnostics.
    pub async fn fetch_global_status_map(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<HashMap<String, String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let rows: Vec<Row> = conn
            .query("SHOW GLOBAL STATUS")
            .await
            .map_err(map_mysql_error)?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            if let (Some(k), Some(v)) = (row.as_ref(0), row.as_ref(1)) {
                map.insert(format_mysql_value(k), format_mysql_value(v));
            }
        }
        Ok(map)
    }

    /// Execute `EXPLAIN FORMAT=JSON` (or `ANALYZE FORMAT=JSON` on MariaDB / `EXPLAIN ANALYZE`
    /// on MySQL 8 & TiDB) on the pinned session connection and return the raw plan payload.
    pub async fn fetch_explain_raw(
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
            ensure_mysql_read_only_safe(cleaned)?;
        }
        let explain_sql = if analyze {
            match self.engine {
                EngineId::MariaDb => format!("ANALYZE FORMAT=JSON {cleaned}"),
                _ => format!("EXPLAIN ANALYZE {cleaned}"),
            }
        } else {
            format!("EXPLAIN FORMAT=JSON {cleaned}")
        };

        let mut slot = self.session_conn.lock().await;
        let conn = self.ensure_session_conn(&mut slot).await?;
        let rows: Vec<Row> = match conn.query(&explain_sql).await {
            Ok(r) => r,
            Err(err) => {
                if is_mysql_conn_broken(&err) {
                    let _ = slot.take();
                }
                return Err(map_mysql_error(err));
            }
        };
        let mut lines = Vec::with_capacity(rows.len());
        for row in rows {
            if row.len() == 1 {
                if let Some(val) = row.as_ref(0) {
                    lines.push(format_mysql_value(val));
                }
            } else {
                let cols: Vec<String> = (0..row.len())
                    .map(|i| row.as_ref(i).map(format_mysql_value).unwrap_or_default())
                    .collect();
                lines.push(cols.join("\t"));
            }
        }
        Ok(lines.join("\n"))
    }

    /// Fetch `SHOW CREATE TABLE` DDL for a table or view.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let active_db = self.active_database();
        let target = match namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(active_db.as_deref())
        {
            Some(db) => format!("{}.{}", quote_mysql_ident(db), quote_mysql_ident(table)),
            None => quote_mysql_ident(table),
        };
        let row: Option<Row> = conn
            .query_first(format!("SHOW CREATE TABLE {target}"))
            .await
            .map_err(map_mysql_error)?;
        let Some(r) = row else {
            return Err(CairnError::not_found(format!(
                "MySQL table or view `{table}` not found"
            )));
        };
        r.get::<String, usize>(1).ok_or_else(|| {
            CairnError::protocol(format!(
                "SHOW CREATE TABLE `{table}` returned missing DDL column"
            ))
        })
    }

    async fn kill_query_on_server(pool: Pool, server_conn_id: u64) {
        let _ = tokio::time::timeout(Duration::from_secs(5), async move {
            if let Ok(mut ctrl) = pool.get_conn().await {
                let _ = ctrl
                    .query_drop(format!("KILL QUERY {server_conn_id}"))
                    .await;
            }
        })
        .await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MysqlArrowKind {
    Int64,
    UInt64,
    Float64,
    Binary,
    Utf8,
}

impl MysqlArrowKind {
    pub fn from_mysql_col(col_type: ColumnType, is_unsigned: bool, is_binary: bool) -> Self {
        match col_type {
            ColumnType::MYSQL_TYPE_TINY
            | ColumnType::MYSQL_TYPE_SHORT
            | ColumnType::MYSQL_TYPE_INT24
            | ColumnType::MYSQL_TYPE_LONG
            | ColumnType::MYSQL_TYPE_LONGLONG => {
                if is_unsigned {
                    Self::UInt64
                } else {
                    Self::Int64
                }
            }
            ColumnType::MYSQL_TYPE_FLOAT | ColumnType::MYSQL_TYPE_DOUBLE => Self::Float64,
            ColumnType::MYSQL_TYPE_TINY_BLOB
            | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
            | ColumnType::MYSQL_TYPE_LONG_BLOB
            | ColumnType::MYSQL_TYPE_BLOB
            | ColumnType::MYSQL_TYPE_BIT
            | ColumnType::MYSQL_TYPE_STRING
            | ColumnType::MYSQL_TYPE_VAR_STRING
            | ColumnType::MYSQL_TYPE_VARCHAR
                if is_binary =>
            {
                Self::Binary
            }
            // DECIMAL, NEWDECIMAL, JSON, DATETIME, TIMESTAMP, VARCHAR (text), etc. -> lossless UTF-8
            _ => Self::Utf8,
        }
    }

    pub fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::UInt64 => DataType::UInt64,
            Self::Float64 => DataType::Float64,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

/// Convert MySQL `Value` rows into an Arrow `RecordBatch` without precision loss or silent NULL corruption.
pub fn build_mysql_batch_from_values(
    schema: &Arc<Schema>,
    kinds: &[MysqlArrowKind],
    rows: &[Vec<Value>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            MysqlArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::NULL) | None => b.append_null(),
                        Some(Value::Int(v)) => b.append_value(*v),
                        Some(Value::UInt(v)) => {
                            let iv = i64::try_from(*v).map_err(|_| {
                                CairnError::protocol(format!(
                                    "MySQL column {col_idx} unsigned value {v} overflows Int64"
                                ))
                            })?;
                            b.append_value(iv);
                        }
                        Some(Value::Bytes(bytes)) => {
                            let text = std::str::from_utf8(bytes).map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL Int64 column {col_idx} contained non-UTF-8 bytes: {e}"
                                ))
                            })?;
                            let iv = text.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL Int64 column {col_idx} failed parsing `{text}`: {e}"
                                ))
                            })?;
                            b.append_value(iv);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "MySQL Int64 column {col_idx} received incompatible value: {}",
                                format_mysql_value(other)
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::UInt64 => {
                let mut b = UInt64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::NULL) | None => b.append_null(),
                        Some(Value::UInt(v)) => b.append_value(*v),
                        Some(Value::Int(v)) => {
                            let uv = u64::try_from(*v).map_err(|_| {
                                CairnError::protocol(format!(
                                    "MySQL UInt64 column {col_idx} received negative value {v}"
                                ))
                            })?;
                            b.append_value(uv);
                        }
                        Some(Value::Bytes(bytes)) => {
                            let text = std::str::from_utf8(bytes).map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL UInt64 column {col_idx} contained non-UTF-8 bytes: {e}"
                                ))
                            })?;
                            let uv = text.trim().parse::<u64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL UInt64 column {col_idx} failed parsing `{text}`: {e}"
                                ))
                            })?;
                            b.append_value(uv);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "MySQL UInt64 column {col_idx} received incompatible value: {}",
                                format_mysql_value(other)
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::NULL) | None => b.append_null(),
                        Some(Value::Double(v)) => b.append_value(*v),
                        Some(Value::Float(v)) => b.append_value(f64::from(*v)),
                        Some(Value::Int(v)) => b.append_value(*v as f64),
                        Some(Value::UInt(v)) => b.append_value(*v as f64),
                        Some(Value::Bytes(bytes)) => {
                            let text = std::str::from_utf8(bytes).map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL Float64 column {col_idx} contained non-UTF-8 bytes: {e}"
                                ))
                            })?;
                            let fv = text.trim().parse::<f64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "MySQL Float64 column {col_idx} failed parsing `{text}`: {e}"
                                ))
                            })?;
                            b.append_value(fv);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "MySQL Float64 column {col_idx} received incompatible value: {}",
                                format_mysql_value(other)
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Bytes(bytes)) => b.append_value(bytes),
                        Some(Value::NULL) | None => b.append_null(),
                        Some(other) => b.append_value(format_mysql_value(other).as_bytes()),
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::NULL) | None => b.append_null(),
                        Some(v) => b.append_value(format_mysql_value(v)),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn format_mysql_value(val: &Value) -> String {
    match val {
        Value::NULL => String::new(),
        Value::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Value::Int(v) => v.to_string(),
        Value::UInt(v) => v.to_string(),
        Value::Float(v) => v.to_string(),
        Value::Double(v) => v.to_string(),
        Value::Date(y, m, d, hh, mm, ss, us) => {
            if *hh == 0 && *mm == 0 && *ss == 0 && *us == 0 {
                format!("{y:04}-{m:02}-{d:02}")
            } else if *us == 0 {
                format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
            } else {
                format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}.{us:06}")
            }
        }
        Value::Time(neg, days, hh, mm, ss, us) => {
            let sign = if *neg { "-" } else { "" };
            let total_hours = u64::from(*days) * 24 + u64::from(*hh);
            if *us == 0 {
                format!("{sign}{total_hours:02}:{mm:02}:{ss:02}")
            } else {
                format!("{sign}{total_hours:02}:{mm:02}:{ss:02}.{us:06}")
            }
        }
    }
}

pub fn map_mysql_error(err: mysql_async::Error) -> CairnError {
    match &err {
        mysql_async::Error::Io(io_err) => return CairnError::network(io_err.to_string()),
        mysql_async::Error::Server(srv) => {
            // 1317 = ER_QUERY_INTERRUPTED
            if srv.code == 1317 {
                return CairnError::Cancelled;
            }
            // 1792 = ER_CANT_EXECUTE_IN_READ_ONLY_TRANSACTION
            if srv.code == 1792 || srv.code == 1290 {
                return CairnError::read_only_violation(&srv.message);
            }
            // 1045 = ER_ACCESS_DENIED_ERROR
            if srv.code == 1045 {
                return CairnError::auth_failed(&srv.message);
            }
            if matches!(srv.code, 1053 | 1927 | 2006 | 2013 | 4031) {
                return CairnError::network(&srv.message);
            }
        }
        _ => {}
    }
    CairnError::protocol(err.to_string())
}

#[async_trait]
impl DataSourceDriver for MysqlDriver {
    fn engine_id(&self) -> EngineId {
        self.engine
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let version: Option<String> = conn
            .query_first("SELECT VERSION()")
            .await
            .map_err(map_mysql_error)?;
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: version,
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let active_cids: Vec<u64> = self
            .active_conn_ids
            .lock()
            .map(|mut guard| guard.drain().map(|(_, cid)| cid).collect())
            .unwrap_or_default();
        for cid in active_cids {
            Self::kill_query_on_server(self.pool.clone(), cid).await;
        }
        {
            let mut session = self.session_conn.lock().await;
            drop(session.take());
        }
        self.in_transaction.store(false, Ordering::SeqCst);
        let _ = self.pool.clone().disconnect().await;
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
impl RelationalDriver for MysqlDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Mysql
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;

        let active_db: Option<String> = match self.active_database() {
            Some(db) => Some(db),
            None => conn
                .query_first::<Option<String>, _>("SELECT DATABASE()")
                .await
                .ok()
                .flatten()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        };

        let (table_rows, col_rows, idx_rows, fk_rows) = if let Some(ref db_name) = active_db {
            let table_rows: Vec<(String, String, String)> = conn
                .exec(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
                     FROM information_schema.TABLES \
                     WHERE TABLE_SCHEMA = ? \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME",
                    (db_name,),
                )
                .await
                .map_err(map_mysql_error)?;

            let col_rows: Vec<MysqlColRow> = conn
                .exec(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, \
                            IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY \
                     FROM information_schema.COLUMNS \
                     WHERE TABLE_SCHEMA = ? \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
                    (db_name,),
                )
                .await
                .map_err(map_mysql_error)?;

            let idx_rows: Vec<(String, String, String, i64, Option<String>)> = conn
                .exec(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE, COLUMN_NAME \
                     FROM information_schema.STATISTICS \
                     WHERE TABLE_SCHEMA = ? \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX",
                    (db_name,),
                )
                .await
                .map_err(map_mysql_error)?;

            let fk_rows: Vec<MysqlFkRow> = conn
                .exec(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME, \
                            REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
                     FROM information_schema.KEY_COLUMN_USAGE \
                     WHERE TABLE_SCHEMA = ? \
                       AND REFERENCED_TABLE_NAME IS NOT NULL \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION",
                    (db_name,),
                )
                .await
                .map_err(map_mysql_error)?;

            (table_rows, col_rows, idx_rows, fk_rows)
        } else {
            let table_rows: Vec<(String, String, String)> = conn
                .query(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
                     FROM information_schema.TABLES \
                     WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME",
                )
                .await
                .map_err(map_mysql_error)?;

            let col_rows: Vec<MysqlColRow> = conn
                .query(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, \
                            IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY \
                     FROM information_schema.COLUMNS \
                     WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
                )
                .await
                .map_err(map_mysql_error)?;

            let idx_rows: Vec<(String, String, String, i64, Option<String>)> = conn
                .query(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE, COLUMN_NAME \
                     FROM information_schema.STATISTICS \
                     WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX",
                )
                .await
                .map_err(map_mysql_error)?;

            let fk_rows: Vec<MysqlFkRow> = conn
                .query(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME, \
                            REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
                     FROM information_schema.KEY_COLUMN_USAGE \
                     WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
                       AND REFERENCED_TABLE_NAME IS NOT NULL \
                     ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION",
                )
                .await
                .map_err(map_mysql_error)?;

            (table_rows, col_rows, idx_rows, fk_rows)
        };

        let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
        for (schema_name, table_name, col_name, col_type, is_null, default_expr, col_key) in
            col_rows
        {
            cols_by_table
                .entry((schema_name, table_name))
                .or_default()
                .push(ColumnMeta {
                    name: col_name,
                    data_type: col_type,
                    nullable: is_null.eq_ignore_ascii_case("YES"),
                    is_primary_key: col_key.eq_ignore_ascii_case("PRI"),
                    default_expr,
                });
        }

        let mut idx_by_table: HashMap<(String, String), HashMap<String, (bool, Vec<String>)>> =
            HashMap::new();
        for (schema_name, table_name, idx_name, non_unique, col_name) in idx_rows {
            let entry = idx_by_table
                .entry((schema_name, table_name))
                .or_default()
                .entry(idx_name)
                .or_insert_with(|| (non_unique == 0, Vec::new()));
            let col_label = col_name.unwrap_or_else(|| "(expr)".to_string());
            entry.1.push(col_label);
        }

        let mut fk_by_table: FkGroupMap = HashMap::new();
        for (schema_name, table_name, con_name, col_name, ref_schema, ref_table, ref_col) in fk_rows
        {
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
            entry.1.push(col_name);
            entry.2.push(ref_col);
        }

        let mut ns_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for (schema_name, table_name, table_type) in table_rows {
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

            ns_map.entry(schema_name).or_default().push(TableMeta {
                name: table_name,
                kind: if table_type.to_ascii_uppercase().contains("VIEW") {
                    "view".to_string()
                } else {
                    "table".to_string()
                },
                columns,
                indexes,
                foreign_keys,
                parent_table: None,
            });
        }

        let mut namespaces: Vec<SchemaNamespace> = ns_map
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
            ensure_mysql_read_only_safe(sql)?;
        }

        let mut conn_slot = self.session_conn.lock().await;
        let conn = self.ensure_session_conn(&mut conn_slot).await?;
        let server_conn_id = u64::from(conn.id());

        let request_id = ctx.request_id;
        if server_conn_id > 0 {
            let mut active = self
                .active_conn_ids
                .lock()
                .map_err(|_| CairnError::internal("active conn_ids mutex poisoned"))?;
            active.insert(request_id, server_conn_id);
        }

        let watcher_done = tokio_util::sync::CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_ctx = ctx.cancel.clone();
        let pool_for_cancel = self.pool.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_ctx.cancelled() => {
                    if server_conn_id > 0 {
                        Self::kill_query_on_server(pool_for_cancel, server_conn_id).await;
                    }
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let started = Instant::now();
        let mut drop_session_conn = false;

        let exec_res: CairnResult<RelationalExecutionOutcome> = async {
            let mut result_set = tokio::select! {
                () = ctx.cancel.cancelled() => {
                    drop_session_conn = true;
                    return Err(CairnError::Cancelled);
                }
                res = conn.query_iter(sql) => match res {
                    Ok(rs) => rs,
                    Err(err) => {
                        if is_mysql_conn_broken(&err) {
                            drop_session_conn = true;
                        }
                        return Err(map_mysql_error(err));
                    }
                },
            };
            let cols = result_set.columns_ref().to_vec();

            if cols.is_empty() {
                let affected = result_set.affected_rows();
                if let Err(err) = result_set.drop_result().await {
                    if is_mysql_conn_broken(&err) {
                        drop_session_conn = true;
                    }
                    return Err(map_mysql_error(err));
                }
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                return Ok(RelationalExecutionOutcome::Affected {
                    rows_affected: affected,
                    elapsed_ms,
                });
            }

            let kinds: Vec<MysqlArrowKind> = cols
                .iter()
                .map(|c| {
                    let flags = c.flags();
                    let is_unsigned = flags.contains(ColumnFlags::UNSIGNED_FLAG);
                    let is_binary = c.character_set() == MYSQL_BINARY_CHARSET_ID
                        || (flags.contains(ColumnFlags::BINARY_FLAG)
                            && matches!(
                                c.column_type(),
                                ColumnType::MYSQL_TYPE_TINY_BLOB
                                    | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
                                    | ColumnType::MYSQL_TYPE_LONG_BLOB
                                    | ColumnType::MYSQL_TYPE_BLOB
                                    | ColumnType::MYSQL_TYPE_BIT
                            ));
                    MysqlArrowKind::from_mysql_col(c.column_type(), is_unsigned, is_binary)
                })
                .collect();

            let fields: Vec<Field> = cols
                .iter()
                .zip(kinds.iter())
                .map(|(c, k)| Field::new(c.name_str().as_ref(), k.arrow_type(), true))
                .collect();
            let summaries: Vec<ColumnSummary> = cols
                .iter()
                .map(|c| ColumnSummary {
                    name: c.name_str().into_owned(),
                    data_type: format!("{:?}", c.column_type()),
                    nullable: true,
                })
                .collect();

            let schema = Arc::new(Schema::new(fields));
            let mut writer = match ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema)) {
                Ok(w) => w,
                Err(e) => {
                    drop_session_conn = true;
                    return Err(e);
                }
            };

            let mut chunk: Vec<Vec<Value>> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
            let mut chunk_bytes: usize = 0;

            let maybe_stream = match result_set.stream::<Row>().await {
                Ok(s) => s,
                Err(err) => {
                    drop_session_conn = true;
                    return Err(map_mysql_error(err));
                }
            };

            if let Some(stream) = maybe_stream {
                futures_util::pin_mut!(stream);
                loop {
                    let next_row = tokio::select! {
                        () = ctx.cancel.cancelled() => {
                            drop_session_conn = true;
                            return Err(CairnError::Cancelled);
                        }
                        res = stream.try_next() => match res {
                            Ok(r) => r,
                            Err(err) => {
                                drop_session_conn = true;
                                return Err(map_mysql_error(err));
                            }
                        },
                    };
                    let Some(row) = next_row else {
                        break;
                    };
                    let vals: Vec<Value> = (0..row.len())
                        .map(|i| row.as_ref(i).cloned().unwrap_or(Value::NULL))
                        .collect();
                    chunk_bytes = chunk_bytes.saturating_add(estimate_mysql_row_bytes(&vals));
                    chunk.push(vals);
                    if chunk.len() >= STREAM_BATCH_ROWS || chunk_bytes >= STREAM_BATCH_MAX_BYTES {
                        let batch = match build_mysql_batch_from_values(&schema, &kinds, &chunk) {
                            Ok(b) => b,
                            Err(e) => {
                                drop_session_conn = true;
                                return Err(e);
                            }
                        };
                        if let Err(e) = writer.write_batch(&batch) {
                            drop_session_conn = true;
                            return Err(e);
                        }
                        chunk.clear();
                        chunk_bytes = 0;
                    }
                }
            }

            if !chunk.is_empty() {
                let batch = match build_mysql_batch_from_values(&schema, &kinds, &chunk) {
                    Ok(b) => b,
                    Err(e) => {
                        drop_session_conn = true;
                        return Err(e);
                    }
                };
                if let Err(e) = writer.write_batch(&batch) {
                    drop_session_conn = true;
                    return Err(e);
                }
            }

            let handle: ArrowPageHandle = writer.finish()?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(RelationalExecutionOutcome::ResultSet {
                handle,
                columns: summaries,
                elapsed_ms,
            })
        }
        .await;

        watcher_done.cancel();
        let _ = watcher.await;
        if let Ok(mut active) = self.active_conn_ids.lock() {
            active.remove(&request_id);
        }

        if drop_session_conn || matches!(exec_res, Err(CairnError::Cancelled)) {
            // Discard potentially desynchronized or broken wire connection.
            // If `in_transaction` is true, leave it armed so the next query reports
            // transaction loss clearly instead of silently reconnecting into autocommit mode.
            let _ = conn_slot.take();
        } else if exec_res.is_ok() {
            if let Some(new_tx_state) = detect_mysql_tx_transition(sql) {
                self.in_transaction.store(new_tx_state, Ordering::SeqCst);
            }
            if let Some(new_db) = extract_mysql_use_database(sql) {
                self.set_active_database(Some(new_db));
            }
        }

        exec_res
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let server_conn_id = {
            let active = self
                .active_conn_ids
                .lock()
                .map_err(|_| CairnError::internal("active conn_ids mutex poisoned"))?;
            active.get(&request_id).copied()
        };
        if let Some(cid) = server_conn_id {
            Self::kill_query_on_server(self.pool.clone(), cid).await;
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
                |(id, user, host, database, command, duration_ms, state, info)| {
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
        let status = self.fetch_global_status_map(ctx).await?;
        let mut metrics = Vec::new();

        for (key, label, unit, category) in [
            (
                "Threads_connected",
                "Connected Threads",
                None,
                "connections",
            ),
            ("Threads_running", "Running Threads", None, "connections"),
            ("Queries", "Total Queries", None, "throughput"),
            ("Questions", "Client Questions", None, "throughput"),
            ("Slow_queries", "Slow Queries", None, "performance"),
            ("Uptime", "Uptime", Some("s"), "server"),
            ("Bytes_received", "Bytes Received", Some("bytes"), "network"),
            ("Bytes_sent", "Bytes Sent", Some("bytes"), "network"),
        ] {
            if let Some(val) = status.get(key) {
                metrics.push(ServerMetricItem {
                    key: key.to_ascii_lowercase(),
                    label: label.to_string(),
                    value: val.clone(),
                    unit: unit.map(str::to_string),
                    category: category.to_string(),
                });
            }
        }

        if let (Some(reqs), Some(reads)) = (
            status
                .get("Innodb_buffer_pool_read_requests")
                .and_then(|s| s.parse::<u64>().ok()),
            status
                .get("Innodb_buffer_pool_reads")
                .and_then(|s| s.parse::<u64>().ok()),
        ) {
            let hit_pct = if reqs > 0 {
                let hits = reqs.saturating_sub(reads);
                (hits as f64 / reqs as f64) * 100.0
            } else {
                100.0
            };
            metrics.push(ServerMetricItem {
                key: "innodb_buffer_hit_ratio".to_string(),
                label: "InnoDB Buffer Hit Ratio".to_string(),
                value: format!("{hit_pct:.2}"),
                unit: Some("%".to_string()),
                category: "cache".to_string(),
            });
        }

        let db_label = self
            .active_database()
            .unwrap_or_else(|| "default".to_string());
        Ok(ServerMetricsSnapshot {
            engine: self.engine,
            summary: format!("{:?} (database `{db_label}`)", self.engine),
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
        let raw = self.fetch_explain_raw(ctx, sql, analyze).await?;
        let trimmed = raw.trim_start();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            parse_mysql_explain_json(&raw, self.engine, analyze)
        } else {
            Ok(parse_mysql_explain_tree(&raw, self.engine, analyze))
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
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let resolved_ns = match namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_database())
        {
            Some(db) => Some(db),
            None => conn
                .query_first::<Option<String>, _>("SELECT DATABASE()")
                .await
                .ok()
                .flatten()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        };

        type InfoRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<u64>,
            Option<u64>,
            Option<String>,
        );
        let info_row: Option<InfoRow> = if let Some(ref db) = resolved_ns {
            conn.exec_first(
                "SELECT TABLE_TYPE, ENGINE, TABLE_COLLATION, DATA_LENGTH, INDEX_LENGTH, TABLE_COMMENT \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                 LIMIT 1",
                (db, table),
            )
            .await
            .map_err(map_mysql_error)?
        } else {
            conn.exec_first(
                "SELECT TABLE_TYPE, ENGINE, TABLE_COLLATION, DATA_LENGTH, INDEX_LENGTH, TABLE_COMMENT \
                 FROM information_schema.TABLES \
                 WHERE TABLE_NAME = ? \
                 LIMIT 1",
                (table,),
            )
            .await
            .map_err(map_mysql_error)?
        };

        let Some((raw_type, engine_name, collation, data_size_bytes, index_size_bytes, comment)) =
            info_row
        else {
            return Err(CairnError::not_found(format!(
                "MySQL table or view `{table}` not found"
            )));
        };

        let table_type = if raw_type
            .as_deref()
            .is_some_and(|t| t.to_ascii_uppercase().contains("VIEW"))
        {
            "view".to_string()
        } else {
            "table".to_string()
        };

        let target = match resolved_ns.as_deref() {
            Some(db) => format!("{}.{}", quote_mysql_ident(db), quote_mysql_ident(table)),
            None => quote_mysql_ident(table),
        };
        let exact_row_count: Option<u64> = conn
            .query_first(format!("SELECT COUNT(*) FROM {target}"))
            .await
            .ok()
            .flatten();

        let total_size_bytes = match (data_size_bytes, index_size_bytes) {
            (Some(d), Some(i)) => Some(d.saturating_add(i)),
            (Some(d), None) => Some(d),
            (None, Some(i)) => Some(i),
            (None, None) => None,
        };

        let ddl = self
            .fetch_table_ddl(resolved_ns.as_deref(), table)
            .await
            .ok();

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: resolved_ns,
            table_type,
            exact_row_count,
            data_size_bytes,
            index_size_bytes,
            total_size_bytes,
            engine_name: engine_name.filter(|s| !s.trim().is_empty()),
            collation: collation.filter(|s| !s.trim().is_empty()),
            comment: comment.filter(|s| !s.trim().is_empty()),
            parent_table: None,
            ddl,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_mysql_use_database_handles_non_ascii_safely_without_panicking() {
        // Non-ASCII inputs where byte index 3 splits a multibyte UTF-8 character
        assert_eq!(extract_mysql_use_database("éé"), None);
        assert_eq!(extract_mysql_use_database("あいう"), None);
        assert_eq!(extract_mysql_use_database("日本語テスト"), None);
        assert_eq!(extract_mysql_use_database("🔑🔑"), None);
        assert_eq!(extract_mysql_use_database("--コメント\nUSE db"), None);

        // Standard USE statements and valid MySQL comments still parse cleanly
        assert_eq!(
            extract_mysql_use_database("USE analytics;"),
            Some("analytics".to_string())
        );
        assert_eq!(
            extract_mysql_use_database("-- switch db\nUSE `my``db`"),
            Some("my`db".to_string())
        );
        assert_eq!(
            extract_mysql_use_database("/* comment */ use `日本語DB` ;"),
            Some("日本語DB".to_string())
        );
    }
}
