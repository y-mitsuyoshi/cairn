//! MySQL / MariaDB / TiDB driver built on `mysql_async` (`default-rustls-ring`, Pure Rust TLS).
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`, zero OpenSSL, zero `brotli`).
//! - Shared wire protocol across MySQL, MariaDB, and TiDB with TiDB dialect awareness
//!   (`TiDB` server detection, `AUTO_RANDOM`, distributed `EXPLAIN ANALYZE` support).
//! - Optional `russh` SSH port-forwarding tunnel.
//! - True Read-Only mode (`SET SESSION TRANSACTION READ ONLY`).
//! - Safe query cancellation via server-side `KILL QUERY <connection_id>`.
//! - Streaming row fetch spilling 4,096-row Arrow `RecordBatch` chunks to `0600` disk files.

use std::collections::HashMap;
use std::path::PathBuf;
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
    ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, HealthStatus, IndexMeta, Paradigm,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString,
    SqlDialect, TableMeta,
};
use mysql_async::consts::ColumnType;
use mysql_async::prelude::Queryable;
use mysql_async::{ClientIdentity, OptsBuilder, Pool, Row, SslOpts, Value};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::ssh::SshTunnelHandle;
use crate::tls::TlsConfig;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;

/// SQL statement applied on MySQL/MariaDB/TiDB session init when Read-Only mode is enabled.
pub const MYSQL_READ_ONLY_SQL: &str = "SET SESSION TRANSACTION READ ONLY";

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

/// Pure-Rust async MySQL / MariaDB / TiDB driver.
pub struct MysqlDriver {
    engine: EngineId,
    pool: Pool,
    active_conn_ids: Arc<Mutex<HashMap<Uuid, u64>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: bool,
}

impl MysqlDriver {
    /// Connect to MySQL / MariaDB / TiDB directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: MysqlConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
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
            let mut ssl =
                SslOpts::default().with_danger_accept_invalid_certs(opts.tls.accept_invalid_certs);
            if let Some(ca_pem) = &opts.tls.ca_cert_pem {
                ssl = ssl.with_root_certs(vec![ca_pem.as_bytes().to_vec().into()]);
            }
            if let (Some(cert_pem), Some(key_pem)) =
                (&opts.tls.client_cert_pem, &opts.tls.client_key_pem)
            {
                let identity = ClientIdentity::new(
                    cert_pem.as_bytes().to_vec().into(),
                    key_pem.as_bytes().to_vec().into(),
                );
                ssl = ssl.with_client_identity(Some(identity));
            }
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
        drop(conn);

        let detected_engine = classify_mysql_engine_from_version(opts.engine, &version);

        Ok(Self {
            engine: detected_engine,
            pool,
            active_conn_ids: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: opts.read_only,
        })
    }

    pub fn tidb_capabilities(&self) -> Option<TidbCapabilities> {
        TidbCapabilities::for_engine(self.engine)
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
                if is_binary =>
            {
                Self::Binary
            }
            // DECIMAL, NEWDECIMAL, JSON, DATETIME, TIMESTAMP, VARCHAR, etc. -> lossless UTF-8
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

/// Convert MySQL `Value` rows into an Arrow `RecordBatch` without precision loss.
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
                        Some(Value::Int(v)) => b.append_value(*v),
                        Some(Value::UInt(v)) => match i64::try_from(*v) {
                            Ok(iv) => b.append_value(iv),
                            Err(_) => b.append_null(),
                        },
                        Some(Value::Bytes(bytes)) => match std::str::from_utf8(bytes)
                            .ok()
                            .and_then(|s| s.parse::<i64>().ok())
                        {
                            Some(iv) => b.append_value(iv),
                            None => b.append_null(),
                        },
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::UInt64 => {
                let mut b = UInt64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::UInt(v)) => b.append_value(*v),
                        Some(Value::Int(v)) => match u64::try_from(*v) {
                            Ok(uv) => b.append_value(uv),
                            Err(_) => b.append_null(),
                        },
                        Some(Value::Bytes(bytes)) => match std::str::from_utf8(bytes)
                            .ok()
                            .and_then(|s| s.parse::<u64>().ok())
                        {
                            Some(uv) => b.append_value(uv),
                            None => b.append_null(),
                        },
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            MysqlArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(Value::Double(v)) => b.append_value(*v),
                        Some(Value::Float(v)) => b.append_value(f64::from(*v)),
                        Some(Value::Int(v)) => b.append_value(*v as f64),
                        Some(Value::UInt(v)) => b.append_value(*v as f64),
                        Some(Value::Bytes(bytes)) => match std::str::from_utf8(bytes)
                            .ok()
                            .and_then(|s| s.parse::<f64>().ok())
                        {
                            Some(fv) => b.append_value(fv),
                            None => b.append_null(),
                        },
                        _ => b.append_null(),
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
            detail: Some(if self.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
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

        let table_rows: Vec<(String, String, String)> = conn
            .query(
                "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
                 ORDER BY TABLE_SCHEMA, TABLE_NAME",
            )
            .await
            .map_err(map_mysql_error)?;

        let col_rows: Vec<(String, String, String, String, String, Option<String>, String)> = conn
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

        let mut ns_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for (schema_name, table_name, table_type) in table_rows {
            let key = (schema_name.clone(), table_name.clone());
            let columns = cols_by_table.remove(&key).unwrap_or_default();
            let indexes = idx_by_table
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

            ns_map.entry(schema_name).or_default().push(TableMeta {
                name: table_name,
                kind: if table_type.to_ascii_uppercase().contains("VIEW") {
                    "view".to_string()
                } else {
                    "table".to_string()
                },
                columns,
                indexes,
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

        let mut conn = self.pool.get_conn().await.map_err(map_mysql_error)?;
        if self.read_only {
            conn.query_drop(MYSQL_READ_ONLY_SQL)
                .await
                .map_err(map_mysql_error)?;
        }

        let server_conn_id: u64 = conn
            .query_first("SELECT CONNECTION_ID()")
            .await
            .map_err(map_mysql_error)?
            .unwrap_or(0);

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
                    let is_unsigned =
                        flags.contains(mysql_async::consts::ColumnFlags::UNSIGNED_FLAG);
                    let is_binary = flags.contains(mysql_async::consts::ColumnFlags::BINARY_FLAG);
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
            let mut write_err: Option<CairnError> = None;

            result_set
                .for_each(|row: Row| {
                    if write_err.is_some() {
                        return;
                    }
                    let vals: Vec<Value> = (0..row.len())
                        .map(|i| row.as_ref(i).cloned().unwrap_or(Value::NULL))
                        .collect();
                    chunk.push(vals);
                    if chunk.len() >= STREAM_BATCH_ROWS {
                        match build_mysql_batch_from_values(&schema, &kinds, &chunk)
                            .and_then(|batch| writer.write_batch(&batch))
                        {
                            Ok(()) => chunk.clear(),
                            Err(e) => write_err = Some(e),
                        }
                    }
                })
                .await
                .map_err(map_mysql_error)?;

            if let Some(err) = write_err {
                return Err(err);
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
}
