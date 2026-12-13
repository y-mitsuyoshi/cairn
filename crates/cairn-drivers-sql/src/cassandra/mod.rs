//! Pure-Rust Apache Cassandra / ScyllaDB driver speaking CQL Binary Protocol v4 (`0x04`/`0x84`).
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`, zero OpenSSL) and optional `russh` SSH tunnel
//!   preserving real `opts.host` SNI/certificate validation over loopback tunnels.
//! - Zeroized SASL PLAIN authentication (`STARTUP` -> `AUTHENTICATE` -> `AUTH_RESPONSE`).
//! - Paginated streaming (`PAGE_SIZE = 4096` + `PAGING_STATE`) into `0600` Arrow IPC spill files.
//! - CQL Read-Only enforcement blocking `BEGIN BATCH`, DML, and DDL statements.
//! - Full `system_schema` introspection (`keyspaces`, `tables`, `views`, `columns`, `indexes`).
//! - Clean stream drop & transparent reconnect on cancellation or broken socket.

pub mod wire;

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float64Builder, Int32Builder, Int64Builder, StringBuilder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, now_epoch_ms, split_statements, ArrowPageWriter, CairnError, CairnResult,
    ColumnMeta, ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, HealthStatus,
    IndexMeta, Paradigm, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SecretString, ServerMetricItem, ServerMetricsSnapshot, SqlDialect,
    StatementKind, TableInfoSummary, TableMeta,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cassandra::wire::{
    decode_cql_cell_to_string, decode_cql_f64, decode_cql_i32, decode_cql_i64, decode_error_body,
    decode_result_body, encode_query_body, encode_sasl_plain_auth_response, encode_startup_body,
    read_cql_frame, write_cql_frame, CqlColumnSpec, CqlFrame, CqlResult, CqlRowsPage, CqlType,
    CONSISTENCY_LOCAL_ONE, CONSISTENCY_LOCAL_QUORUM, CONSISTENCY_ONE, CONSISTENCY_QUORUM,
    OP_AUTHENTICATE, OP_AUTH_CHALLENGE, OP_AUTH_RESPONSE, OP_AUTH_SUCCESS, OP_ERROR, OP_QUERY,
    OP_READY, OP_RESULT, OP_STARTUP,
};
use crate::ssh::{SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT};
use crate::tls::{build_rustls_config, ensure_rustls_ring_provider, parse_server_name, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const CQL_PAGE_SIZE: i32 = 4_096;

/// Connection options for Apache Cassandra / ScyllaDB.
#[derive(Clone)]
pub struct CassandraConnectOptions {
    pub host: String,
    pub port: u16,
    pub keyspace: Option<String>,
    pub username: Option<String>,
    pub password: Option<SecretString>,
    /// Optional CQL consistency level (`ONE`, `LOCAL_ONE`, `QUORUM`, `LOCAL_QUORUM`).
    pub consistency: Option<String>,
    pub read_only: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
}

impl fmt::Debug for CassandraConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CassandraConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("keyspace", &self.keyspace)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("consistency", &self.consistency)
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

fn parse_consistency(raw: Option<&str>) -> u16 {
    match raw.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("QUORUM") => CONSISTENCY_QUORUM,
        Some("LOCAL_QUORUM") => CONSISTENCY_LOCAL_QUORUM,
        Some("ONE") => CONSISTENCY_ONE,
        _ => CONSISTENCY_LOCAL_ONE,
    }
}

fn quote_cql_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn escape_cql_str(val: &str) -> String {
    val.replace('\'', "''")
}

/// Returns `true` when `cql` is strictly safe to execute in Read-Only mode.
///
/// Splits statements first so `USE ks; DROP TABLE users;` cannot bypass the guard,
/// and blocks `BEGIN [UNLOGGED|COUNTER] BATCH`, `INSERT`, `UPDATE`, `DELETE`, `CREATE`, `ALTER`,
/// `DROP`, `TRUNCATE`, `GRANT`, and `REVOKE`.
pub fn is_cql_read_only_safe(cql: &str) -> bool {
    let stmts = split_statements(cql, SqlDialect::Cql);
    if stmts.is_empty() {
        return true;
    }
    for stmt in &stmts {
        let trimmed = strip_cql_leading_comments(&stmt.raw_slice);
        if trimmed.is_empty() {
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("BEGIN")
            || upper.starts_with("APPLY")
            || upper.starts_with("BATCH")
            || upper.starts_with("INSERT")
            || upper.starts_with("UPDATE")
            || upper.starts_with("DELETE")
            || upper.starts_with("CREATE")
            || upper.starts_with("ALTER")
            || upper.starts_with("DROP")
            || upper.starts_with("TRUNCATE")
            || upper.starts_with("GRANT")
            || upper.starts_with("REVOKE")
        {
            return false;
        }
        if upper.starts_with("USE ")
            || upper.starts_with("USE\t")
            || upper.starts_with("USE\n")
            || upper.starts_with("USE\r")
            || upper.starts_with("USE\"")
        {
            continue;
        }
        if stmt.kind != StatementKind::Read {
            return false;
        }
    }
    true
}

fn strip_cql_leading_comments(sql: &str) -> &str {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--").or_else(|| s.strip_prefix("//")) {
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
            return "";
        }
        break;
    }
    s
}

enum CqlStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl CqlStream {
    async fn write_frame(&mut self, stream_id: i16, opcode: u8, body: &[u8]) -> CairnResult<()> {
        match self {
            Self::Plain(s) => write_cql_frame(s, stream_id, opcode, body).await,
            Self::Tls(s) => write_cql_frame(&mut **s, stream_id, opcode, body).await,
        }
    }

    async fn read_frame(&mut self) -> CairnResult<CqlFrame> {
        match self {
            Self::Plain(s) => read_cql_frame(s).await,
            Self::Tls(s) => read_cql_frame(&mut **s).await,
        }
    }

    async fn query_page(
        &mut self,
        cql: &str,
        consistency: u16,
        page_size: Option<i32>,
        paging_state: Option<&[u8]>,
    ) -> CairnResult<CqlResult> {
        let body = encode_query_body(cql, consistency, page_size, paging_state)?;
        self.write_frame(1, OP_QUERY, &body).await?;
        let resp = self.read_frame().await?;
        match resp.opcode {
            OP_RESULT => decode_result_body(&resp.body),
            OP_ERROR => Err(decode_error_body(&resp.body)?.into_cairn_error()),
            other => Err(CairnError::protocol(format!(
                "unexpected CQL response opcode 0x{other:02x}"
            ))),
        }
    }
}

async fn open_cql_stream(
    opts: &CassandraConnectOptions,
    tunnel_local_addr: Option<SocketAddr>,
    active_keyspace: Option<&str>,
) -> CairnResult<CqlStream> {
    let connect_timeout = opts
        .connect_timeout
        .filter(|d| !d.is_zero())
        .unwrap_or(DEFAULT_CONNECT_TIMEOUT);

    let dial_host = crate::strip_ipv6_brackets(&opts.host);
    let host_display = crate::format_host_port(&opts.host, opts.port);

    let connect_fut = async {
        let tcp = match tunnel_local_addr {
            Some(addr) => TcpStream::connect(addr).await.map_err(|e| {
                CairnError::network(format!(
                    "failed connecting to Cassandra SSH tunnel {addr}: {e}"
                ))
            })?,
            None => TcpStream::connect((dial_host, opts.port))
                .await
                .map_err(|e| {
                    CairnError::network(format!(
                        "failed connecting to Cassandra {host_display}: {e}"
                    ))
                })?,
        };
        let _ = tcp.set_nodelay(true);

        let mut stream = if opts.tls.enabled {
            let rustls_cfg = Arc::new(build_rustls_config(&opts.tls)?);
            let connector = TlsConnector::from(rustls_cfg);
            let server_name = parse_server_name(dial_host)?;
            let tls_stream = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| CairnError::tls(format!("Cassandra TLS handshake failed: {e}")))?;
            CqlStream::Tls(Box::new(tls_stream))
        } else {
            CqlStream::Plain(tcp)
        };

        // STARTUP handshake
        let startup_body = encode_startup_body();
        stream.write_frame(1, OP_STARTUP, &startup_body).await?;
        let resp = stream.read_frame().await?;
        match resp.opcode {
            OP_READY => {}
            OP_AUTHENTICATE => {
                let user = opts.username.as_deref().unwrap_or("");
                let auth_body = encode_sasl_plain_auth_response(user, opts.password.as_ref())?;
                stream.write_frame(1, OP_AUTH_RESPONSE, &auth_body).await?;
                let auth_resp = stream.read_frame().await?;
                match auth_resp.opcode {
                    OP_AUTH_SUCCESS | OP_READY => {}
                    OP_AUTH_CHALLENGE => {
                        return Err(CairnError::auth_failed(
                            "Cassandra server requested unsupported multi-step SASL challenge",
                        ));
                    }
                    OP_ERROR => {
                        return Err(decode_error_body(&auth_resp.body)?.into_cairn_error());
                    }
                    other => {
                        return Err(CairnError::protocol(format!(
                            "unexpected CQL opcode 0x{other:02x} after AUTH_RESPONSE"
                        )));
                    }
                }
            }
            OP_ERROR => return Err(decode_error_body(&resp.body)?.into_cairn_error()),
            other => {
                return Err(CairnError::protocol(format!(
                    "unexpected CQL opcode 0x{other:02x} after STARTUP"
                )));
            }
        }

        // Apply initial keyspace if specified
        if let Some(ks) = active_keyspace.map(str::trim).filter(|s| !s.is_empty()) {
            let use_cql = format!("USE {}", quote_cql_ident(ks));
            let _ = stream
                .query_page(
                    &use_cql,
                    parse_consistency(opts.consistency.as_deref()),
                    None,
                    None,
                )
                .await?;
        }

        Ok(stream)
    };

    tokio::time::timeout(connect_timeout, connect_fut)
        .await
        .map_err(|_| {
            CairnError::timeout(format!(
                "Cassandra connection to {}:{} timed out after {}s",
                opts.host,
                opts.port,
                connect_timeout.as_secs()
            ))
        })?
}

fn build_cql_arrow_batch(
    schema: &Arc<Schema>,
    specs: &[CqlColumnSpec],
    rows: &[Vec<Option<Vec<u8>>>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(specs.len());

    for (col_idx, spec) in specs.iter().enumerate() {
        let array: ArrayRef = match spec.col_type.arrow_data_type() {
            DataType::Boolean => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => {
                            if raw.len() != 1 {
                                return Err(CairnError::protocol(
                                    "invalid CQL boolean cell length",
                                ));
                            }
                            b.append_value(raw[0] != 0);
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int32 => {
                let mut b = Int32Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => b.append_value(decode_cql_i32(&spec.col_type, raw)?),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => b.append_value(decode_cql_i64(raw)?),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => b.append_value(decode_cql_f64(&spec.col_type, raw)?),
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => b.append_value(raw),
                    }
                }
                Arc::new(b.finish())
            }
            _ => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx).and_then(Option::as_deref) {
                        None => b.append_null(),
                        Some(raw) => {
                            let s = decode_cql_cell_to_string(&spec.col_type, raw)?;
                            b.append_value(s);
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

fn cql_cell_str(page: &CqlRowsPage, row_idx: usize, col_idx: usize) -> Option<String> {
    let raw = page.rows.get(row_idx)?.get(col_idx)?.as_deref()?;
    let col_ty = page
        .columns
        .get(col_idx)
        .map(|c| &c.col_type)
        .unwrap_or(&CqlType::Varchar);
    decode_cql_cell_to_string(col_ty, raw).ok()
}

/// Pure-Rust Apache Cassandra / ScyllaDB CQL v4 driver.
pub struct CassandraDriver {
    opts: CassandraConnectOptions,
    consistency: u16,
    stream: AsyncMutex<Option<CqlStream>>,
    active_keyspace: RwLock<Option<String>>,
    tunnel_local_addr: Option<SocketAddr>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    active_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl CassandraDriver {
    /// Connect to Apache Cassandra / ScyllaDB directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: CassandraConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let tunnel_local_addr = tunnel.as_ref().map(SshTunnelHandle::local_addr);
        let initial_ks = opts
            .keyspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let stream = open_cql_stream(&opts, tunnel_local_addr, initial_ks.as_deref()).await?;
        let consistency = parse_consistency(opts.consistency.as_deref());
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);
        let ro = opts.read_only;

        Ok(Self {
            opts,
            consistency,
            stream: AsyncMutex::new(Some(stream)),
            active_keyspace: RwLock::new(initial_ks),
            tunnel_local_addr,
            tunnel: AsyncMutex::new(tunnel),
            spill_dir,
            read_only: Arc::new(AtomicBool::new(ro)),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_keyspace(&self) -> Option<String> {
        self.active_keyspace.read().ok().and_then(|g| g.clone())
    }

    fn set_active_keyspace(&self, ks: Option<String>) {
        if let Ok(mut g) = self.active_keyspace.write() {
            *g = ks.filter(|s| !s.trim().is_empty());
        }
    }

    async fn ensure_stream<'a>(
        &self,
        slot: &'a mut Option<CqlStream>,
    ) -> CairnResult<&'a mut CqlStream> {
        if slot.is_none() {
            let ks = self.active_keyspace();
            let fresh = open_cql_stream(&self.opts, self.tunnel_local_addr, ks.as_deref()).await?;
            *slot = Some(fresh);
        }
        slot.as_mut()
            .ok_or_else(|| CairnError::internal("Cassandra CQL stream unavailable"))
    }

    async fn query_all_rows(
        &self,
        cql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<CqlRowsPage> {
        let mut slot = self.stream.lock().await;
        let stream = self.ensure_stream(&mut slot).await?;
        let mut all_rows = Vec::new();
        let mut columns = Vec::new();
        let mut paging_state: Option<Vec<u8>> = None;
        let mut empty_pages = 0usize;

        loop {
            let res = tokio::select! {
                () = cancel.cancelled() => {
                    *slot = None;
                    return Err(CairnError::Cancelled);
                }
                r = tokio::time::timeout(
                    Duration::from_secs(300),
                    stream.query_page(
                        cql,
                        self.consistency,
                        Some(CQL_PAGE_SIZE),
                        paging_state.as_deref(),
                    ),
                ) => match r {
                    Ok(inner) => inner,
                    Err(_) => {
                        *slot = None;
                        return Err(CairnError::timeout("Cassandra CQL query timed out after 300s"));
                    }
                },
            };
            let page = match res {
                Ok(CqlResult::Rows(p)) => p,
                Ok(_) => break,
                Err(err) => {
                    if matches!(
                        err,
                        CairnError::Network(_) | CairnError::Protocol(_) | CairnError::Timeout(_)
                    ) {
                        *slot = None;
                    }
                    return Err(err);
                }
            };
            if columns.is_empty() && !page.columns.is_empty() {
                columns = page.columns;
            }
            if page.rows.is_empty() && page.paging_state.is_some() {
                empty_pages += 1;
                if empty_pages > 16 {
                    *slot = None;
                    return Err(CairnError::protocol(
                        "Cassandra server returned >16 consecutive empty pages with paging_state",
                    ));
                }
            } else {
                empty_pages = 0;
            }
            all_rows.extend(page.rows);
            if page.paging_state.is_some() && page.paging_state == paging_state {
                *slot = None;
                return Err(CairnError::protocol(
                    "Cassandra server repeated identical paging_state token",
                ));
            }
            paging_state = page.paging_state;
            if paging_state.is_none() {
                break;
            }
        }

        Ok(CqlRowsPage {
            columns,
            paging_state: None,
            rows: all_rows,
        })
    }
}

#[async_trait]
impl DataSourceDriver for CassandraDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Cassandra
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let page = self
            .query_all_rows(
                "SELECT release_version, cluster_name FROM system.local",
                &ctx.cancel,
            )
            .await?;
        let ver = cql_cell_str(&page, 0, 0).unwrap_or_else(|| "4.0".to_string());
        let cluster = cql_cell_str(&page, 0, 1);
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("Cassandra {ver}")),
            detail: Some(match cluster {
                Some(c) if !c.is_empty() => format!(
                    "{c}, {}",
                    if self.is_read_only() {
                        "read-only"
                    } else {
                        "read-write"
                    }
                ),
                _ => {
                    if self.is_read_only() {
                        "read-only".to_string()
                    } else {
                        "read-write".to_string()
                    }
                }
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        if let Ok(mut guard) = self.active_cancels.lock() {
            for (_, tok) in guard.drain() {
                tok.cancel();
            }
        }
        {
            let mut slot = self.stream.lock().await;
            drop(slot.take());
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
impl RelationalDriver for CassandraDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Cql
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let active_ks = self.active_keyspace();
        let ks_filter = match active_ks.as_deref() {
            Some(ks) => format!(" WHERE keyspace_name = '{}'", escape_cql_str(ks)),
            None => String::new(),
        };

        let tables_page = self
            .query_all_rows(
                &format!("SELECT keyspace_name, table_name FROM system_schema.tables{ks_filter}"),
                &ctx.cancel,
            )
            .await?;
        let views_page = self
            .query_all_rows(
                &format!("SELECT keyspace_name, view_name FROM system_schema.views{ks_filter}"),
                &ctx.cancel,
            )
            .await
            .ok();
        let cols_page = self
            .query_all_rows(
                &format!(
                    "SELECT keyspace_name, table_name, column_name, type, kind, position \
                     FROM system_schema.columns{ks_filter}"
                ),
                &ctx.cancel,
            )
            .await?;
        let idx_page = self
            .query_all_rows(
                &format!(
                    "SELECT keyspace_name, table_name, index_name, options \
                     FROM system_schema.indexes{ks_filter}"
                ),
                &ctx.cancel,
            )
            .await
            .ok();

        let is_system_ks = |ks: &str| {
            matches!(
                ks,
                "system"
                    | "system_schema"
                    | "system_auth"
                    | "system_distributed"
                    | "system_traces"
                    | "system_views"
                    | "system_virtual_schema"
            )
        };

        type ColKey = (String, String);
        let mut cols_by_table: HashMap<ColKey, Vec<(u8, i32, ColumnMeta)>> = HashMap::new();
        for i in 0..cols_page.rows.len() {
            let Some(ks) = cql_cell_str(&cols_page, i, 0) else {
                continue;
            };
            if active_ks.is_none() && is_system_ks(&ks) {
                continue;
            }
            let Some(tbl) = cql_cell_str(&cols_page, i, 1) else {
                continue;
            };
            let Some(col) = cql_cell_str(&cols_page, i, 2) else {
                continue;
            };
            let dtype = cql_cell_str(&cols_page, i, 3).unwrap_or_else(|| "text".to_string());
            let kind = cql_cell_str(&cols_page, i, 4).unwrap_or_else(|| "regular".to_string());
            let pos = cql_cell_str(&cols_page, i, 5)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let is_pk = kind == "partition_key" || kind == "clustering";
            let kind_rank = match kind.as_str() {
                "partition_key" => 0,
                "clustering" => 1,
                "static" => 2,
                _ => 3,
            };
            cols_by_table.entry((ks, tbl)).or_default().push((
                kind_rank,
                pos,
                ColumnMeta {
                    name: col,
                    data_type: dtype,
                    nullable: !is_pk,
                    is_primary_key: is_pk,
                    default_expr: None,
                },
            ));
        }

        let mut idx_by_table: HashMap<ColKey, Vec<IndexMeta>> = HashMap::new();
        if let Some(ref ip) = idx_page {
            for i in 0..ip.rows.len() {
                let (Some(ks), Some(tbl), Some(iname)) = (
                    cql_cell_str(ip, i, 0),
                    cql_cell_str(ip, i, 1),
                    cql_cell_str(ip, i, 2),
                ) else {
                    continue;
                };
                let target_col = cql_cell_str(ip, i, 3)
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| v.get("target").and_then(|t| t.as_str()).map(str::to_string));
                let cols = target_col.map(|c| vec![c]).unwrap_or_default();
                idx_by_table.entry((ks, tbl)).or_default().push(IndexMeta {
                    name: iname,
                    columns: cols,
                    unique: false,
                });
            }
        }

        let mut ns_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for i in 0..tables_page.rows.len() {
            let (Some(ks), Some(tbl)) = (
                cql_cell_str(&tables_page, i, 0),
                cql_cell_str(&tables_page, i, 1),
            ) else {
                continue;
            };
            if active_ks.is_none() && is_system_ks(&ks) {
                continue;
            }
            let mut raw_cols = cols_by_table
                .remove(&(ks.clone(), tbl.clone()))
                .unwrap_or_default();
            raw_cols.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then(a.1.cmp(&b.1))
                    .then(a.2.name.cmp(&b.2.name))
            });
            let columns: Vec<ColumnMeta> = raw_cols.into_iter().map(|(_, _, c)| c).collect();
            let mut indexes = idx_by_table
                .remove(&(ks.clone(), tbl.clone()))
                .unwrap_or_default();
            indexes.sort_by(|a, b| a.name.cmp(&b.name));
            ns_map.entry(ks).or_default().push(TableMeta {
                name: tbl,
                kind: "table".to_string(),
                columns,
                indexes,
                foreign_keys: Vec::new(),
                parent_table: None,
            });
        }

        if let Some(ref vp) = views_page {
            for i in 0..vp.rows.len() {
                let (Some(ks), Some(vname)) = (cql_cell_str(vp, i, 0), cql_cell_str(vp, i, 1))
                else {
                    continue;
                };
                if active_ks.is_none() && is_system_ks(&ks) {
                    continue;
                }
                let columns = cols_by_table
                    .remove(&(ks.clone(), vname.clone()))
                    .map(|mut rc| {
                        rc.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
                        rc.into_iter().map(|(_, _, c)| c).collect()
                    })
                    .unwrap_or_default();
                ns_map.entry(ks).or_default().push(TableMeta {
                    name: vname,
                    kind: "materialized_view".to_string(),
                    columns,
                    indexes: Vec::new(),
                    foreign_keys: Vec::new(),
                    parent_table: None,
                });
            }
        }

        let mut namespaces: Vec<SchemaNamespace> = ns_map
            .into_iter()
            .map(|(name, mut tables)| {
                tables.sort_by(|a, b| a.name.cmp(&b.name));
                SchemaNamespace { name, tables }
            })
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
        if (self.is_read_only() || ctx.read_only) && !is_cql_read_only_safe(sql) {
            return Err(CairnError::read_only_violation(
                "Cassandra Read-Only mode blocks write, batch, and DDL CQL statements",
            ));
        }

        let req_cancel = ctx.cancel.child_token();
        if let Ok(mut map) = self.active_cancels.lock() {
            map.insert(ctx.request_id, req_cancel.clone());
        }

        let started = Instant::now();
        let outcome = async {
            let mut slot = self.stream.lock().await;
            let stream = self.ensure_stream(&mut slot).await?;

            let mut writer_opt: Option<ArrowPageWriter> = None;
            let mut schema_opt: Option<Arc<Schema>> = None;
            let mut col_specs: Vec<CqlColumnSpec> = Vec::new();
            let mut summaries: Vec<ColumnSummary> = Vec::new();
            let mut paging_state: Option<Vec<u8>> = None;
            let mut is_result_set = false;
            let mut empty_pages = 0usize;

            loop {
                let res = tokio::select! {
                    () = req_cancel.cancelled() => {
                        *slot = None;
                        return Err(CairnError::Cancelled);
                    }
                    r = tokio::time::timeout(
                        Duration::from_secs(300),
                        stream.query_page(
                            sql,
                            self.consistency,
                            Some(CQL_PAGE_SIZE),
                            paging_state.as_deref(),
                        ),
                    ) => match r {
                        Ok(inner) => inner,
                        Err(_) => {
                            *slot = None;
                            return Err(CairnError::timeout("Cassandra CQL query timed out after 300s"));
                        }
                    },
                };

                match res {
                    Ok(CqlResult::Rows(page)) => {
                        is_result_set = true;
                        if schema_opt.is_none() {
                            col_specs = page.columns;
                            let fields: Vec<Field> = col_specs
                                .iter()
                                .map(|c| Field::new(&c.name, c.col_type.arrow_data_type(), true))
                                .collect();
                            summaries = col_specs
                                .iter()
                                .map(|c| ColumnSummary {
                                    name: c.name.clone(),
                                    data_type: c.col_type.display_name(),
                                    nullable: true,
                                })
                                .collect();
                            let schema = Arc::new(Schema::new(fields));
                            let writer =
                                ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
                            schema_opt = Some(schema);
                            writer_opt = Some(writer);
                        }
                        if page.rows.is_empty() && page.paging_state.is_some() {
                            empty_pages += 1;
                            if empty_pages > 16 {
                                *slot = None;
                                return Err(CairnError::protocol(
                                    "Cassandra server returned >16 consecutive empty pages with paging_state",
                                ));
                            }
                        } else {
                            empty_pages = 0;
                        }
                        if !page.rows.is_empty() {
                            if let (Some(schema), Some(writer)) = (&schema_opt, writer_opt.as_mut())
                            {
                                let batch = build_cql_arrow_batch(schema, &col_specs, &page.rows)?;
                                writer.write_batch(&batch)?;
                            }
                        }
                        if page.paging_state.is_some() && page.paging_state == paging_state {
                            *slot = None;
                            return Err(CairnError::protocol(
                                "Cassandra server repeated identical paging_state token",
                            ));
                        }
                        paging_state = page.paging_state;
                        if paging_state.is_none() {
                            break;
                        }
                    }
                    Ok(CqlResult::SetKeyspace(ks)) => {
                        self.set_active_keyspace(Some(ks));
                        break;
                    }
                    Ok(CqlResult::Void | CqlResult::SchemaChange | CqlResult::Prepared) => {
                        break;
                    }
                    Err(err) => {
                        if matches!(
                            err,
                            CairnError::Network(_)
                                | CairnError::Protocol(_)
                                | CairnError::Timeout(_)
                        ) {
                            *slot = None;
                        }
                        return Err(err);
                    }
                }
            }

            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if is_result_set {
                let writer = writer_opt.ok_or_else(|| {
                    CairnError::internal("Cassandra Arrow writer missing for result set")
                })?;
                let handle = writer.finish()?;
                Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns: summaries,
                    elapsed_ms,
                })
            } else {
                Ok(RelationalExecutionOutcome::Affected {
                    rows_affected: 0,
                    elapsed_ms,
                })
            }
        }
        .await;

        if let Ok(mut map) = self.active_cancels.lock() {
            map.remove(&ctx.request_id);
        }
        outcome
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        if let Ok(map) = self.active_cancels.lock() {
            if let Some(tok) = map.get(&request_id) {
                tok.cancel();
            }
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
        let ks = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_keyspace())
            .ok_or_else(|| {
                CairnError::invalid_input("Cassandra table DDL requires a keyspace namespace")
            })?;
        let cql = format!(
            "SELECT column_name, type, kind, position \
             FROM system_schema.columns \
             WHERE keyspace_name = '{}' AND table_name = '{}'",
            escape_cql_str(&ks),
            escape_cql_str(table)
        );
        let page = self.query_all_rows(&cql, &ctx.cancel).await?;
        if page.rows.is_empty() {
            return Err(CairnError::not_found(format!(
                "Cassandra table `{ks}.{table}` not found"
            )));
        }

        let mut pks: Vec<(i32, String)> = Vec::new();
        let mut clustering: Vec<(i32, String)> = Vec::new();
        let mut lines: Vec<String> = Vec::new();

        for i in 0..page.rows.len() {
            let Some(col) = cql_cell_str(&page, i, 0) else {
                continue;
            };
            let dtype = cql_cell_str(&page, i, 1).unwrap_or_else(|| "text".to_string());
            let kind = cql_cell_str(&page, i, 2).unwrap_or_else(|| "regular".to_string());
            let pos = cql_cell_str(&page, i, 3)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let static_kw = if kind == "static" { " STATIC" } else { "" };
            lines.push(format!("    {} {dtype}{static_kw}", quote_cql_ident(&col)));
            if kind == "partition_key" {
                pks.push((pos, quote_cql_ident(&col)));
            } else if kind == "clustering" {
                clustering.push((pos, quote_cql_ident(&col)));
            }
        }
        pks.sort_by_key(|(p, _)| *p);
        clustering.sort_by_key(|(p, _)| *p);

        let pk_part = if pks.len() > 1 {
            format!(
                "({})",
                pks.into_iter()
                    .map(|(_, c)| c)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            pks.into_iter()
                .map(|(_, c)| c)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut pk_clause = pk_part;
        if !clustering.is_empty() {
            let clust_str = clustering
                .into_iter()
                .map(|(_, c)| c)
                .collect::<Vec<_>>()
                .join(", ");
            if !pk_clause.is_empty() {
                let _ = write!(&mut pk_clause, ", {clust_str}");
            } else {
                pk_clause = clust_str;
            }
        }
        if !pk_clause.is_empty() {
            lines.push(format!("    PRIMARY KEY ({pk_clause})"));
        }

        Ok(format!(
            "CREATE TABLE {}.{} (\n{}\n);",
            quote_cql_ident(&ks),
            quote_cql_ident(table),
            lines.join(",\n")
        ))
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let page = self
            .query_all_rows(
                "SELECT keyspace_name FROM system_schema.keyspaces",
                &ctx.cancel,
            )
            .await?;
        let mut names = Vec::with_capacity(page.rows.len());
        for i in 0..page.rows.len() {
            if let Some(ks) = cql_cell_str(&page, i, 0) {
                names.push(ks);
            }
        }
        names.sort();
        Ok(names)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "Cassandra keyspace name cannot be empty",
            ));
        }
        let mut slot = self.stream.lock().await;
        let stream = self.ensure_stream(&mut slot).await?;
        let _ = stream
            .query_page(
                &format!("USE {}", quote_cql_ident(trimmed)),
                self.consistency,
                None,
                None,
            )
            .await?;
        self.set_active_keyspace(Some(trimmed.to_string()));
        Ok(())
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let local_page = self
            .query_all_rows(
                "SELECT cluster_name, data_center, rack, release_version, cql_version FROM system.local",
                &ctx.cancel,
            )
            .await?;
        let peers_page = self
            .query_all_rows("SELECT peer FROM system.peers", &ctx.cancel)
            .await
            .ok();

        let cluster = cql_cell_str(&local_page, 0, 0).unwrap_or_else(|| "cluster".to_string());
        let dc = cql_cell_str(&local_page, 0, 1).unwrap_or_else(|| "unknown".to_string());
        let rack = cql_cell_str(&local_page, 0, 2).unwrap_or_else(|| "unknown".to_string());
        let release = cql_cell_str(&local_page, 0, 3).unwrap_or_else(|| "unknown".to_string());
        let cql_ver = cql_cell_str(&local_page, 0, 4).unwrap_or_else(|| "3.0.0".to_string());
        let peer_count = peers_page.map_or(0, |p| p.rows.len());

        let metrics = vec![
            ServerMetricItem {
                key: "cluster_name".to_string(),
                label: "Cluster Name".to_string(),
                value: cluster.clone(),
                unit: None,
                category: "cluster".to_string(),
            },
            ServerMetricItem {
                key: "data_center".to_string(),
                label: "Data Center".to_string(),
                value: dc,
                unit: None,
                category: "cluster".to_string(),
            },
            ServerMetricItem {
                key: "rack".to_string(),
                label: "Rack".to_string(),
                value: rack,
                unit: None,
                category: "cluster".to_string(),
            },
            ServerMetricItem {
                key: "release_version".to_string(),
                label: "Release Version".to_string(),
                value: release.clone(),
                unit: None,
                category: "server".to_string(),
            },
            ServerMetricItem {
                key: "cql_version".to_string(),
                label: "CQL Version".to_string(),
                value: cql_ver,
                unit: None,
                category: "server".to_string(),
            },
            ServerMetricItem {
                key: "peer_nodes".to_string(),
                label: "Peer Nodes".to_string(),
                value: peer_count.to_string(),
                unit: Some("nodes".to_string()),
                category: "cluster".to_string(),
            },
        ];

        Ok(ServerMetricsSnapshot {
            engine: EngineId::Cassandra,
            summary: format!(
                "Cassandra `{cluster}` v{release} ({} total nodes)",
                peer_count + 1
            ),
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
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
        let ks = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_keyspace())
            .ok_or_else(|| {
                CairnError::invalid_input("Cassandra get_table_info requires a keyspace namespace")
            })?;

        let meta_cql = format!(
            "SELECT comment FROM system_schema.tables \
             WHERE keyspace_name = '{}' AND table_name = '{}'",
            escape_cql_str(&ks),
            escape_cql_str(table)
        );
        let meta_page = self.query_all_rows(&meta_cql, &ctx.cancel).await?;
        let comment = cql_cell_str(&meta_page, 0, 0).filter(|s| !s.trim().is_empty());

        let count_cql = format!(
            "SELECT COUNT(*) FROM {}.{}",
            quote_cql_ident(&ks),
            quote_cql_ident(table)
        );
        let exact_row_count = self
            .query_all_rows(&count_cql, &ctx.cancel)
            .await
            .ok()
            .and_then(|p| cql_cell_str(&p, 0, 0))
            .and_then(|s| s.parse::<u64>().ok());

        let ddl = self.get_table_ddl(ctx, Some(&ks), table).await.ok();

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: Some(ks),
            table_type: "table".to_string(),
            exact_row_count,
            data_size_bytes: None,
            index_size_bytes: None,
            total_size_bytes: None,
            engine_name: Some("Apache Cassandra".to_string()),
            collation: None,
            comment,
            parent_table: None,
            ddl,
        })
    }
}
