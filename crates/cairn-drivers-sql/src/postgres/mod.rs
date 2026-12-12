//! PostgreSQL driver built on `tokio-postgres` + `tokio-postgres-rustls` (`rustls` + `ring`).
//!
//! Features:
//! - Pure Rust TLS (no OpenSSL, no `brotli`).
//! - Optional `russh` SSH port-forwarding tunnel.
//! - True Read-Only mode (`SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`).
//! - Native query cancellation via `tokio_postgres::CancelToken`.
//! - Streaming cursor (`query_raw`) spilling 4,096-row Arrow `RecordBatch` chunks to `0600` disk files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float64Builder, Int32Builder, Int64Builder, StringBuilder,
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
use futures_util::TryStreamExt;
use tokio::sync::Mutex as AsyncMutex;
use tokio_postgres::types::Type;
use tokio_postgres::{CancelToken, Client, NoTls, Row};
use tokio_postgres_rustls::MakeRustlsConnect;
use uuid::Uuid;

use crate::ssh::SshTunnelHandle;
use crate::tls::{build_rustls_config, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;

/// SQL command applied immediately on session connect when Read-Only mode is enabled.
pub const POSTGRES_READ_ONLY_SQL: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";

/// Connection parameters for PostgreSQL.
pub struct PostgresConnectOptions {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
}

/// Pure-Rust async PostgreSQL driver.
pub struct PostgresDriver {
    client: Arc<Client>,
    cancel_token: CancelToken,
    tls_for_cancel: Option<rustls::ClientConfig>,
    active_requests: Arc<Mutex<HashMap<Uuid, CancelToken>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    conn_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    spill_dir: PathBuf,
    read_only: bool,
}

impl PostgresDriver {
    /// Connect to PostgreSQL directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: PostgresConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        let (effective_host, effective_port) = match &tunnel {
            Some(t) => ("127.0.0.1".to_string(), t.local_addr().port()),
            None => (opts.host.clone(), opts.port),
        };

        let mut pg_cfg = tokio_postgres::Config::new();
        pg_cfg.host(&effective_host);
        pg_cfg.port(effective_port);
        pg_cfg.dbname(&opts.database);
        pg_cfg.user(&opts.username);
        if let Some(pw) = &opts.password {
            pg_cfg.password(pw.expose());
        }
        pg_cfg.application_name("cairn");

        let (client, conn_task, tls_for_cancel) = if opts.tls.enabled {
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

        if opts.read_only {
            client
                .batch_execute(POSTGRES_READ_ONLY_SQL)
                .await
                .map_err(map_pg_error)?;
        }

        let cancel_token = client.cancel_token();
        Ok(Self {
            client: Arc::new(client),
            cancel_token,
            tls_for_cancel,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            conn_task: Mutex::new(Some(conn_task)),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: opts.read_only,
        })
    }

    async fn send_cancel(cancel_token: CancelToken, tls_cfg: Option<rustls::ClientConfig>) {
        if let Some(cfg) = tls_cfg {
            let _ = cancel_token.cancel_query(MakeRustlsConnect::new(cfg)).await;
        } else {
            let _ = cancel_token.cancel_query(NoTls).await;
        }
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
            // NUMERIC, JSON, JSONB, UUID, TIMESTAMPTZ, TEXT, etc. preserved losslessly as UTF-8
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
                        _ => b.append_null(),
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
                            _ => b.append_null(),
                        }
                    } else {
                        match row.try_get::<_, Option<i32>>(idx) {
                            Ok(Some(v)) => b.append_value(v),
                            _ => b.append_null(),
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
                        _ => b.append_null(),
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
                            _ => b.append_null(),
                        }
                    } else {
                        match row.try_get::<_, Option<f64>>(idx) {
                            Ok(Some(v)) => b.append_value(v),
                            _ => b.append_null(),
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
                        _ => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
            PgArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    if let Ok(opt_str) = row.try_get::<_, Option<String>>(idx) {
                        match opt_str {
                            Some(s) => b.append_value(s),
                            None => b.append_null(),
                        }
                    } else if let Ok(opt_raw) = row.try_get::<_, Option<RawTextCell>>(idx) {
                        match opt_raw {
                            Some(raw) => b.append_value(raw.0),
                            None => b.append_null(),
                        }
                    } else {
                        b.append_null();
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

/// Fallback text extractor allowing arbitrary PostgreSQL types (`NUMERIC`, `TIMESTAMPTZ`,
/// `UUID`, `INET`, custom enums) to be surfaced losslessly without panicking.
struct RawTextCell(String);

impl<'a> tokio_postgres::types::FromSql<'a> for RawTextCell {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        // PostgreSQL JSONB binary wire format prefixes UTF-8 JSON with version byte `0x01`.
        let payload = if *ty == Type::JSONB && raw.first() == Some(&1u8) {
            &raw[1..]
        } else {
            raw
        };
        match std::str::from_utf8(payload) {
            Ok(text) => Ok(Self(text.to_string())),
            Err(_) => {
                let mut hex = String::with_capacity(2 + payload.len() * 2);
                hex.push_str("0x");
                for &byte in payload {
                    use std::fmt::Write;
                    let _ = write!(&mut hex, "{byte:02x}");
                }
                Ok(Self(hex))
            }
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

async fn stream_pg_rows_to_arrow(
    client: &Client,
    stmt: &tokio_postgres::Statement,
    spill_dir: &Path,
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
    let stream = client
        .query_raw(stmt, empty_params)
        .await
        .map_err(map_pg_error)?;
    futures_util::pin_mut!(stream);

    let mut chunk: Vec<Row> = Vec::with_capacity(STREAM_BATCH_ROWS.min(256));
    while let Some(row) = stream.try_next().await.map_err(map_pg_error)? {
        chunk.push(row);
        if chunk.len() >= STREAM_BATCH_ROWS {
            let batch = build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
            writer.write_batch(&batch)?;
            chunk.clear();
        }
    }

    if !chunk.is_empty() {
        let batch = build_pg_batch(&schema, &kinds, &pg_types, &chunk)?;
        writer.write_batch(&batch)?;
    }

    let handle = writer.finish()?;
    Ok((handle, summaries))
}

pub fn map_pg_error(err: tokio_postgres::Error) -> CairnError {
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
    }
    CairnError::protocol(err.to_string())
}

#[async_trait]
impl DataSourceDriver for PostgresDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Postgres
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let row = self
            .client
            .query_one("SELECT version()", &[])
            .await
            .map_err(map_pg_error)?;
        let ver: String = row.try_get(0).map_err(map_pg_error)?;
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(ver),
            detail: Some(if self.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        if let Ok(mut guard) = self.conn_task.lock() {
            if let Some(task) = guard.take() {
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

        let table_rows = self
            .client
            .query(
                "SELECT table_schema, table_name, table_type \
                 FROM information_schema.tables \
                 WHERE table_schema NOT IN ('pg_catalog', 'information_schema') \
                 ORDER BY table_schema, table_name",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        let col_rows = self
            .client
            .query(
                "SELECT c.table_schema, c.table_name, c.column_name, c.data_type, \
                        c.is_nullable, c.column_default, \
                        EXISTS ( \
                            SELECT 1 FROM information_schema.table_constraints tc \
                            JOIN information_schema.key_column_usage kcu \
                              ON tc.constraint_name = kcu.constraint_name \
                             AND tc.table_schema = kcu.table_schema \
                            WHERE tc.constraint_type = 'PRIMARY KEY' \
                              AND tc.table_schema = c.table_schema \
                              AND tc.table_name = c.table_name \
                              AND kcu.column_name = c.column_name \
                        ) AS is_pk \
                 FROM information_schema.columns c \
                 WHERE c.table_schema NOT IN ('pg_catalog', 'information_schema') \
                 ORDER BY c.table_schema, c.table_name, c.ordinal_position",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        let idx_rows = self
            .client
            .query(
                "SELECT ns.nspname, t.relname, i.relname, ix.indisunique, a.attname \
                 FROM pg_index ix \
                 JOIN pg_class t ON t.oid = ix.indrelid \
                 JOIN pg_class i ON i.oid = ix.indexrelid \
                 JOIN pg_namespace ns ON ns.oid = t.relnamespace \
                 JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ANY(ix.indkey) \
                 WHERE ns.nspname NOT IN ('pg_catalog', 'information_schema') \
                 ORDER BY ns.nspname, t.relname, i.relname",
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
                nullable: r.try_get::<_, String>(4).map_err(map_pg_error)? == "YES",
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

        let mut namespaces_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for r in table_rows {
            let schema_name: String = r.try_get(0).map_err(map_pg_error)?;
            let table_name: String = r.try_get(1).map_err(map_pg_error)?;
            let table_type: String = r.try_get(2).map_err(map_pg_error)?;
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

            namespaces_map
                .entry(schema_name)
                .or_default()
                .push(TableMeta {
                    name: table_name,
                    kind: if table_type.eq_ignore_ascii_case("VIEW") {
                        "view".to_string()
                    } else {
                        "table".to_string()
                    },
                    columns,
                    indexes,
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

        let request_id = ctx.request_id;
        {
            let mut active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, self.cancel_token.clone());
        }

        let watcher_done = tokio_util::sync::CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let cancel_token_ctx = ctx.cancel.clone();
        let pg_cancel = self.cancel_token.clone();
        let tls_cancel = self.tls_for_cancel.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_token_ctx.cancelled() => {
                    Self::send_cancel(pg_cancel, tls_cancel).await;
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let started = Instant::now();
        let result = async {
            let stmt = self.client.prepare(sql).await.map_err(map_pg_error)?;
            if !stmt.columns().is_empty() {
                let (handle, columns) =
                    stream_pg_rows_to_arrow(&self.client, &stmt, &self.spill_dir).await?;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                })
            } else {
                let affected = self
                    .client
                    .execute(&stmt, &[])
                    .await
                    .map_err(map_pg_error)?;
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
        if let Ok(mut active) = self.active_requests.lock() {
            active.remove(&request_id);
        }

        result
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let token = {
            let active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.get(&request_id).cloned()
        };
        if let Some(tok) = token {
            Self::send_cancel(tok, self.tls_for_cancel.clone()).await;
        }
        Ok(())
    }
}
