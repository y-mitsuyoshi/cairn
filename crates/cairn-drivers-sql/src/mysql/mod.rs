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
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arrow_array::builder::{
    BinaryBuilder, Float64Builder, Int64Builder, StringBuilder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, ArrowPageHandle, ArrowPageWriter, CairnError, CairnResult, ColumnMeta,
    ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, ForeignKeyMeta, HealthStatus,
    IndexMeta, Paradigm, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SecretString, SqlDialect, TableMeta,
};
use futures_util::TryStreamExt;
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::Queryable;
use mysql_async::{ClientIdentity, Conn, OptsBuilder, Pool, Row, SslOpts, Value};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::ssh::SshTunnelHandle;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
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
}

fn quote_mysql_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

/// Build validated `mysql_async::SslOpts` from `TlsConfig`, preserving CA chain verification
/// when connecting over an authenticated SSH loopback tunnel.
pub fn build_mysql_ssl_opts(tls: &TlsConfig, via_ssh_tunnel: bool) -> CairnResult<SslOpts> {
    let mut ssl = SslOpts::default().with_danger_accept_invalid_certs(tls.accept_invalid_certs);
    if via_ssh_tunnel && !tls.accept_invalid_certs {
        // When tunneling to 127.0.0.1:<ephemeral>, keep CA chain verification active while
        // bypassing the loopback hostname mismatch (SSH bastion host key is already verified).
        ssl = ssl.with_danger_skip_domain_validation(true);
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
    default_database: Option<String>,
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
        let (effective_host, effective_port) = match &tunnel {
            Some(t) => ("127.0.0.1".to_string(), t.local_addr().port()),
            None => (opts.host.clone(), opts.port),
        };

        let mut builder = OptsBuilder::default()
            .ip_or_hostname(effective_host)
            .tcp_port(effective_port)
            .user(Some(opts.username.clone()))
            .pass(opts.password.as_ref().map(|p| p.expose().to_string()))
            .db_name(opts.database.clone());

        if opts.tls.enabled {
            let ssl = build_mysql_ssl_opts(&opts.tls, via_ssh)?;
            builder = builder.ssl_opts(ssl);
        }

        let pool = Pool::new(builder);
        let mut conn = pool.get_conn().await.map_err(map_mysql_error)?;
        let version: String = conn
            .query_first("SELECT VERSION()")
            .await
            .map_err(map_mysql_error)?
            .unwrap_or_default();

        if opts.read_only {
            conn.query_drop(MYSQL_READ_ONLY_SQL)
                .await
                .map_err(map_mysql_error)?;
        }

        let detected_engine = classify_mysql_engine_from_version(opts.engine, &version);

        Ok(Self {
            engine: detected_engine,
            pool,
            session_conn: AsyncMutex::new(Some(conn)),
            default_database: opts.database.filter(|d| !d.trim().is_empty()),
            active_conn_ids: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn tidb_capabilities(&self) -> Option<TidbCapabilities> {
        TidbCapabilities::for_engine(self.engine)
    }

    async fn ensure_session_conn<'a>(
        &self,
        slot: &'a mut Option<Conn>,
    ) -> CairnResult<&'a mut Conn> {
        if slot.is_none() {
            let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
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
        conn.query_drop(sql).await.map_err(map_mysql_error)?;
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    /// Fetch `SHOW CREATE TABLE` DDL for a table or view.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        let target = match namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.default_database.as_deref())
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
        if let Ok(mut ctrl) = pool.get_conn().await {
            let _ = ctrl
                .query_drop(format!("KILL QUERY {server_conn_id}"))
                .await;
        }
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
    if let mysql_async::Error::Server(ref srv) = err {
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

        let active_db: Option<String> = conn
            .query_first::<Option<String>, _>("SELECT DATABASE()")
            .await
            .ok()
            .flatten()
            .flatten()
            .or_else(|| self.default_database.clone())
            .filter(|s| !s.trim().is_empty());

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

            let idx_rows: Vec<(String, String, String, i64, String)> = conn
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

            let idx_rows: Vec<(String, String, String, i64, String)> = conn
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
            entry.1.push(col_name);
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
            let mut result_set = conn.query_iter(sql).await.map_err(map_mysql_error)?;
            let cols = result_set.columns_ref().to_vec();

            if cols.is_empty() {
                let affected = result_set.affected_rows();
                result_set.drop_result().await.map_err(map_mysql_error)?;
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
            let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;

            let mut chunk: Vec<Vec<Value>> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));

            if let Some(stream) = result_set.stream::<Row>().await.map_err(map_mysql_error)? {
                futures_util::pin_mut!(stream);
                while let Some(row) = stream.try_next().await.map_err(map_mysql_error)? {
                    if ctx.cancel.is_cancelled() {
                        drop_session_conn = true;
                        return Err(CairnError::Cancelled);
                    }
                    let vals: Vec<Value> = (0..row.len())
                        .map(|i| row.as_ref(i).cloned().unwrap_or(Value::NULL))
                        .collect();
                    chunk.push(vals);
                    if chunk.len() >= STREAM_BATCH_ROWS {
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
                    }
                }
            }

            if !chunk.is_empty() {
                let batch = build_mysql_batch_from_values(&schema, &kinds, &chunk)?;
                writer.write_batch(&batch)?;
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
            // Discard potentially desynchronized wire connection; next call acquires a fresh one.
            let _ = conn_slot.take();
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
}
