//! Pure-Rust Microsoft SQL Server / Azure SQL driver speaking TDS 7.4 and TDS 8.0.
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`, zero OpenSSL) supporting BOTH TDS 7.4 TLS-in-PRELOGIN
//!   (`TdsTlsHandshakeStream`) and TDS 8.0 strict TLS-first, plus `russh` SSH tunnel preserving
//!   real `opts.host` SNI/certificate validation over loopback tunnels.
//! - SQL Auth (`LOGIN7` nibble-swap XOR `0xA5`) and Microsoft Entra `FEDAUTH` bearer token auth.
//! - Native Azure SQL / AlwaysOn `ReadOnlyIntent (0x20)` flag + Read-Only statement guard.
//! - Native TDS `ATTENTION (0x06)` out-of-band cancellation with `DONE_ATTN` synchronization.
//! - Streaming spill into `0600` Arrow IPC files (`ArrowPageWriter`).
//! - Full `INFORMATION_SCHEMA` / `sys.*` introspection, DDL reconstruction, `sys.dm_exec_requests`
//!   process list & `KILL <spid>`, `SET SHOWPLAN_XML ON` explain, and `TableInfoSummary`.

pub mod wire;

use std::collections::{BTreeMap, HashMap};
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
    default_spill_dir, now_epoch_ms, parse_text_explain_plan, split_statements, ArrowPageWriter,
    CairnError, CairnResult, ColumnMeta, ColumnSummary, ConnectionConfig, CredentialProvider,
    DataSourceDriver, EngineId, ExecutionContext, ExplainPlanResult, ForeignKeyMeta, HealthStatus,
    IndexMeta, Paradigm, Redactor, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SecretString, ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry,
    SqlDialect, StatementKind, TableInfoSummary, TableMeta,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cloud_iam::{
    resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions, ResolvedCloudSecretKind,
};
use crate::mssql::wire::{
    decode_prelogin_encryption, encode_login7, encode_prelogin, encode_sql_batch,
    parse_tds_token_stream, read_tds_message, write_tds_message, Login7Params, TdsColumnMeta,
    TdsParsedResponse, TdsServerError, TdsTlsHandshakeStream, TdsValue, PRELOGIN_ENCRYPT_NOT_SUP,
    PRELOGIN_ENCRYPT_OFF, PRELOGIN_ENCRYPT_ON, PRELOGIN_ENCRYPT_REQ, TDS_DEFAULT_PACKET_SIZE,
    TDS_PACKET_ATTENTION, TDS_PACKET_LOGIN7, TDS_PACKET_PRELOGIN, TDS_PACKET_SQL_BATCH,
};
use crate::ssh::{SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT};
use crate::tls::{build_rustls_config, ensure_rustls_ring_provider, parse_server_name, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;
const DEFAULT_QUERY_IO_TIMEOUT: Duration = Duration::from_secs(300);

type TableKey = (String, String);
type FkGroupMap = HashMap<TableKey, BTreeMap<String, (String, Vec<String>, Vec<String>)>>;

/// Connection parameters for Microsoft SQL Server / Azure SQL.
#[derive(Clone)]
pub struct MssqlConnectOptions {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<SecretString>,
    /// Optional Microsoft Entra / Azure AD OAuth2 token transmitted via TDS `FEDAUTH`.
    pub access_token: Option<SecretString>,
    pub read_only: bool,
    pub tls: TlsConfig,
    /// When `true` (and `tls.enabled == true`), use TDS 8.0 strict TLS-first handshake.
    /// When `false`, use TDS 7.4 TLS-in-PRELOGIN negotiation.
    pub tls_strict_tds8: bool,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
}

impl fmt::Debug for MssqlConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MssqlConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("read_only", &self.read_only)
            .field("tls", &self.tls)
            .field("tls_strict_tds8", &self.tls_strict_tds8)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

impl MssqlConnectOptions {
    /// Resolve Microsoft Entra ID (`AzureScope::AzureSql`) bearer token via Cloud IAM and inject
    /// it into `self.access_token` (for TDS `FEDAUTH`).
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
        if let Some(resolved) =
            resolve_sql_cloud_iam_secret(&effective_cfg, creds, runtime, cancel).await?
        {
            match resolved.kind {
                ResolvedCloudSecretKind::BearerToken => {
                    self.access_token = Some(resolved.secret);
                }
                ResolvedCloudSecretKind::DatabasePassword => {
                    self.password = Some(resolved.secret);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }
}

fn quote_tsql_ident(ident: &str) -> String {
    format!("[{}]", ident.replace(']', "]]"))
}

fn escape_tsql_str(val: &str) -> String {
    val.replace('\'', "''")
}

/// Verify that a T-SQL batch is strictly read-only, including semicolon-free multi-statement
/// batches such as `SELECT 1\nDROP TABLE users` and `SELECT * INTO new_tbl FROM src`.
pub fn is_tsql_read_only_safe(sql: &str) -> bool {
    let stmts = split_statements(sql, SqlDialect::TSql);
    if stmts.is_empty() {
        return true;
    }
    if !stmts.iter().all(|s| s.kind == StatementKind::Read) {
        return false;
    }

    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut block_comment_depth = 0usize;

    while i < len {
        let b = bytes[i];
        if block_comment_depth > 0 {
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                block_comment_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                block_comment_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        // Line comment -- ...
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment /* ... */ (nested in T-SQL)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            block_comment_depth = 1;
            i += 2;
            continue;
        }
        // Single-quoted string literal ('...')
        if b == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Double-quoted identifier ("...")
        if b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Bracketed identifier ([...])
        if b == b'[' {
            i += 1;
            while i < len {
                if bytes[i] == b']' {
                    i += 1;
                    if i < len && bytes[i] == b']' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            paren_depth = paren_depth.saturating_add(1);
            i += 1;
            continue;
        }
        if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let kw = &sql[start..i];
            if matches!(
                kw.to_ascii_uppercase().as_str(),
                "INSERT"
                    | "UPDATE"
                    | "DELETE"
                    | "MERGE"
                    | "DROP"
                    | "CREATE"
                    | "ALTER"
                    | "TRUNCATE"
                    | "EXEC"
                    | "EXECUTE"
                    | "GRANT"
                    | "REVOKE"
                    | "DENY"
                    | "KILL"
                    | "BACKUP"
                    | "RESTORE"
                    | "BULK"
                    | "DBCC"
                    | "SHUTDOWN"
                    | "RECONFIGURE"
                    | "WRITETEXT"
                    | "UPDATETEXT"
                    | "READTEXT"
                    | "SETUSER"
                    | "REVERT"
                    | "OPENROWSET"
                    | "OPENDATASOURCE"
                    | "OPENQUERY"
                    | "SP_EXECUTESQL"
                    | "XP_CMDSHELL"
            ) {
                return false;
            }
            if paren_depth == 0
                && matches!(
                    kw.to_ascii_uppercase().as_str(),
                    "INTO"
                        | "SET"
                        | "USE"
                        | "GO"
                        | "BEGIN"
                        | "COMMIT"
                        | "ROLLBACK"
                        | "SAVE"
                        | "DECLARE"
                        | "OPEN"
                        | "CLOSE"
                        | "DEALLOCATE"
                        | "RAISERROR"
                        | "THROW"
                        | "WAITFOR"
                        | "CHECKPOINT"
                        | "ENABLE"
                        | "DISABLE"
                        | "SEND"
                        | "RECEIVE"
                )
            {
                return false;
            }
            continue;
        }
        i += 1;
    }

    true
}

fn map_tds_errors(errors: &[TdsServerError]) -> Option<CairnError> {
    let fatal = errors.iter().find(|e| e.class >= 11)?;
    if matches!(fatal.number, 18456 | 18452 | 4060) {
        return Some(CairnError::auth_failed(format!(
            "SQL Server error {}: {}",
            fatal.number, fatal.message
        )));
    }
    if matches!(fatal.number, 3906 | 3961) {
        return Some(CairnError::read_only_violation(format!(
            "SQL Server error {}: {}",
            fatal.number, fatal.message
        )));
    }
    Some(CairnError::protocol(format!(
        "SQL Server error {} (state {}, severity {}): {}",
        fatal.number, fatal.state, fatal.class, fatal.message
    )))
}

enum TdsStream {
    Plain(TcpStream),
    Tls74(Box<TlsStream<TdsTlsHandshakeStream<TcpStream>>>),
    Tls80(Box<TlsStream<TcpStream>>),
}

impl TdsStream {
    async fn write_message(
        &mut self,
        packet_type: u8,
        payload: &[u8],
        packet_size: usize,
    ) -> CairnResult<()> {
        match self {
            Self::Plain(s) => write_tds_message(s, packet_type, payload, packet_size).await,
            Self::Tls74(s) => write_tds_message(&mut **s, packet_type, payload, packet_size).await,
            Self::Tls80(s) => write_tds_message(&mut **s, packet_type, payload, packet_size).await,
        }
    }

    async fn read_message(&mut self) -> CairnResult<(u8, Vec<u8>)> {
        match self {
            Self::Plain(s) => read_tds_message(s).await,
            Self::Tls74(s) => read_tds_message(&mut **s).await,
            Self::Tls80(s) => read_tds_message(&mut **s).await,
        }
    }
}

struct TdsSession {
    stream: TdsStream,
    packet_size: usize,
    tx_descriptor: u64,
    server_version: Option<String>,
}

async fn open_tds_session(
    opts: &MssqlConnectOptions,
    tunnel_local_addr: Option<SocketAddr>,
    active_database: &str,
    read_only_intent: bool,
) -> CairnResult<TdsSession> {
    let connect_timeout = opts
        .connect_timeout
        .filter(|d| !d.is_zero())
        .unwrap_or(DEFAULT_CONNECT_TIMEOUT);

    let dial_host = crate::strip_ipv6_brackets(&opts.host);
    let host_display = crate::format_host_port(&opts.host, opts.port);

    let connect_fut = async {
        let mut tcp = match tunnel_local_addr {
            Some(addr) => TcpStream::connect(addr).await.map_err(|e| {
                CairnError::network(format!(
                    "failed connecting to SQL Server SSH tunnel {addr}: {e}"
                ))
            })?,
            None => TcpStream::connect((dial_host, opts.port))
                .await
                .map_err(|e| {
                    CairnError::network(format!(
                        "failed connecting to SQL Server {host_display}: {e}"
                    ))
                })?,
        };
        let _ = tcp.set_nodelay(true);

        let mut stream = if opts.tls.enabled && opts.tls_strict_tds8 {
            // TDS 8.0 strict mode: TLS handshake first, then PRELOGIN inside TLS.
            let rustls_cfg = Arc::new(build_rustls_config(&opts.tls)?);
            let connector = TlsConnector::from(rustls_cfg);
            let server_name = parse_server_name(dial_host)?;
            let mut tls_stream = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| CairnError::tls(format!("SQL Server TDS 8.0 TLS failed: {e}")))?;

            let prelogin_req = encode_prelogin(PRELOGIN_ENCRYPT_ON);
            write_tds_message(
                &mut tls_stream,
                TDS_PACKET_PRELOGIN,
                &prelogin_req,
                TDS_DEFAULT_PACKET_SIZE,
            )
            .await?;
            let _ = read_tds_message(&mut tls_stream).await?;
            TdsStream::Tls80(Box::new(tls_stream))
        } else {
            // TDS 7.4 PRELOGIN negotiation
            let req_enc = if opts.tls.enabled {
                PRELOGIN_ENCRYPT_ON
            } else {
                PRELOGIN_ENCRYPT_NOT_SUP
            };
            let prelogin_req = encode_prelogin(req_enc);
            write_tds_message(
                &mut tcp,
                TDS_PACKET_PRELOGIN,
                &prelogin_req,
                TDS_DEFAULT_PACKET_SIZE,
            )
            .await?;
            let (_, prelogin_resp) = read_tds_message(&mut tcp).await?;
            let srv_enc = decode_prelogin_encryption(&prelogin_resp)?;

            if opts.tls.enabled {
                if srv_enc != PRELOGIN_ENCRYPT_ON && srv_enc != PRELOGIN_ENCRYPT_REQ {
                    return Err(CairnError::tls(format!(
                        "SQL Server declined TLS encryption in PRELOGIN (flag 0x{srv_enc:02x}) while TLS was required"
                    )));
                }
                let rustls_cfg = Arc::new(build_rustls_config(&opts.tls)?);
                let connector = TlsConnector::from(rustls_cfg);
                let server_name = parse_server_name(dial_host)?;
                let passthrough = Arc::new(AtomicBool::new(false));
                let wrapped = TdsTlsHandshakeStream::new(tcp, Arc::clone(&passthrough));
                let tls_stream = connector
                    .connect(server_name, wrapped)
                    .await
                    .map_err(|e| CairnError::tls(format!("SQL Server TDS 7.4 TLS failed: {e}")))?;
                // TLS handshake complete -> switch PRELOGIN adapter to direct passthrough.
                passthrough.store(true, Ordering::Release);
                TdsStream::Tls74(Box::new(tls_stream))
            } else if srv_enc != PRELOGIN_ENCRYPT_NOT_SUP && srv_enc != PRELOGIN_ENCRYPT_OFF {
                return Err(CairnError::tls(
                    "SQL Server requires TLS encryption; enable TLS in connection settings",
                ));
            } else {
                TdsStream::Plain(tcp)
            }
        };

        // Send LOGIN7
        let login_payload = encode_login7(&Login7Params {
            host: &opts.host,
            database: active_database,
            username: &opts.username,
            password: opts.password.as_ref(),
            access_token: opts.access_token.as_ref(),
            read_only_intent,
        })?;
        stream
            .write_message(TDS_PACKET_LOGIN7, &login_payload, TDS_DEFAULT_PACKET_SIZE)
            .await?;
        let (_, login_resp_bytes) = stream.read_message().await?;
        let parsed = parse_tds_token_stream(&login_resp_bytes)?;
        if let Some(err) = map_tds_errors(&parsed.errors) {
            return Err(err);
        }

        Ok(TdsSession {
            stream,
            packet_size: parsed
                .negotiated_packet_size
                .unwrap_or(TDS_DEFAULT_PACKET_SIZE),
            tx_descriptor: parsed.tx_descriptor.unwrap_or(0),
            server_version: parsed.server_version,
        })
    };

    tokio::time::timeout(connect_timeout, connect_fut)
        .await
        .map_err(|_| {
            CairnError::timeout(format!(
                "SQL Server connection to {}:{} timed out after {}s",
                opts.host,
                opts.port,
                connect_timeout.as_secs()
            ))
        })?
}

fn build_tds_arrow_batch(
    schema: &Arc<Schema>,
    columns: &[TdsColumnMeta],
    rows: &[Vec<TdsValue>],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(columns.len());

    for (col_idx, col) in columns.iter().enumerate() {
        let array: ArrayRef = match col.col_type.arrow_data_type() {
            DataType::Boolean => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(TdsValue::Bool(v)) => b.append_value(*v),
                        Some(TdsValue::Null) | None => b.append_null(),
                        Some(TdsValue::I32(v)) => b.append_value(*v != 0),
                        Some(TdsValue::I64(v)) => b.append_value(*v != 0),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected TDS boolean value in column {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int32 => {
                let mut b = Int32Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(TdsValue::I32(v)) => b.append_value(*v),
                        Some(TdsValue::I64(v)) => {
                            let iv = i32::try_from(*v).map_err(|_| {
                                CairnError::protocol("TDS integer overflows Int32 column")
                            })?;
                            b.append_value(iv);
                        }
                        Some(TdsValue::Null) | None => b.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected TDS Int32 value in column {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(TdsValue::I64(v)) => b.append_value(*v),
                        Some(TdsValue::I32(v)) => b.append_value(i64::from(*v)),
                        Some(TdsValue::Null) | None => b.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected TDS Int64 value in column {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match row.get(col_idx) {
                        Some(TdsValue::F64(v)) => b.append_value(*v),
                        Some(TdsValue::I32(v)) => b.append_value(f64::from(*v)),
                        Some(TdsValue::I64(v)) => b.append_value(*v as f64),
                        Some(TdsValue::Null) | None => b.append_null(),
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected TDS Float64 value in column {col_idx}: {other:?}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            DataType::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row.get(col_idx) {
                        Some(TdsValue::Bytes(bytes)) => b.append_value(bytes),
                        Some(TdsValue::Null) | None => b.append_null(),
                        Some(other) => {
                            if let Some(s) = other.clone().into_string_lossless() {
                                b.append_value(s.as_bytes());
                            } else {
                                b.append_null();
                            }
                        }
                    }
                }
                Arc::new(b.finish())
            }
            _ => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match row
                        .get(col_idx)
                        .cloned()
                        .and_then(TdsValue::into_string_lossless)
                    {
                        Some(s) => b.append_value(s),
                        None => b.append_null(),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn tds_cell_str(resp: &TdsParsedResponse, row_idx: usize, col_idx: usize) -> Option<String> {
    resp.rows
        .get(row_idx)?
        .get(col_idx)?
        .clone()
        .into_string_lossless()
}

/// Pure-Rust Microsoft SQL Server / Azure SQL driver (TDS 7.4 / 8.0).
pub struct MssqlDriver {
    opts: MssqlConnectOptions,
    session: AsyncMutex<Option<TdsSession>>,
    active_database: RwLock<String>,
    server_version: RwLock<Option<String>>,
    tunnel_local_addr: Option<SocketAddr>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    active_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl MssqlDriver {
    /// Connect to Microsoft SQL Server / Azure SQL directly or via an active `SshTunnelHandle`.
    pub async fn connect(
        opts: MssqlConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let tunnel_local_addr = tunnel.as_ref().map(SshTunnelHandle::local_addr);
        let initial_db = opts.database.clone();
        let initial_ro = opts.read_only;
        let session = open_tds_session(&opts, tunnel_local_addr, &initial_db, initial_ro).await?;
        let ver = session.server_version.clone();
        let spill_dir = opts.spill_dir.clone().unwrap_or_else(default_spill_dir);

        Ok(Self {
            opts,
            session: AsyncMutex::new(Some(session)),
            active_database: RwLock::new(initial_db),
            server_version: RwLock::new(ver),
            tunnel_local_addr,
            tunnel: AsyncMutex::new(tunnel),
            spill_dir,
            read_only: Arc::new(AtomicBool::new(initial_ro)),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Resolve Microsoft Entra ID (`AzureScope::AzureSql`) FEDAUTH token into `opts` and connect
    /// to SQL Server / Azure SQL.
    pub async fn connect_with_cloud_iam(
        mut opts: MssqlConnectOptions,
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

    pub fn active_database(&self) -> String {
        self.active_database
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.opts.database.clone())
    }

    fn set_active_database(&self, db: String) {
        if let Ok(mut g) = self.active_database.write() {
            *g = db;
        }
    }

    async fn ensure_session<'a>(
        &self,
        slot: &'a mut Option<TdsSession>,
    ) -> CairnResult<&'a mut TdsSession> {
        if slot.is_none() {
            let db = self.active_database();
            let fresh =
                open_tds_session(&self.opts, self.tunnel_local_addr, &db, self.is_read_only())
                    .await?;
            if let Some(ref v) = fresh.server_version {
                if let Ok(mut vg) = self.server_version.write() {
                    *vg = Some(v.clone());
                }
            }
            *slot = Some(fresh);
        }
        slot.as_mut()
            .ok_or_else(|| CairnError::internal("SQL Server TDS session unavailable"))
    }

    async fn run_batch_locked(
        &self,
        slot: &mut Option<TdsSession>,
        sql: &str,
        cancel: &CancellationToken,
        io_timeout: Duration,
    ) -> CairnResult<TdsParsedResponse> {
        if cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let sess = self.ensure_session(slot).await?;
        let batch_payload = encode_sql_batch(sql, sess.tx_descriptor);
        let pkt_sz = sess.packet_size;

        if let Err(err) = sess
            .stream
            .write_message(TDS_PACKET_SQL_BATCH, &batch_payload, pkt_sz)
            .await
        {
            *slot = None;
            return Err(err);
        }

        let read_res = tokio::select! {
            () = cancel.cancelled() => {
                // Send native TDS ATTENTION (0x06) cancellation packet and wait briefly for ack,
                // then always drop the session because `read_tds_message` is not cancel-safe.
                let _ = sess.stream.write_message(TDS_PACKET_ATTENTION, &[], pkt_sz).await;
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    for _ in 0..8 {
                        let Ok((_, raw)) = sess.stream.read_message().await else {
                            return;
                        };
                        if let Ok(parsed) = parse_tds_token_stream(&raw) {
                            if parsed.saw_attn_ack {
                                return;
                            }
                        }
                    }
                })
                .await;
                *slot = None;
                return Err(CairnError::Cancelled);
            }
            r = tokio::time::timeout(io_timeout, sess.stream.read_message()) => match r {
                Ok(inner) => inner,
                Err(_) => {
                    let _ = sess.stream.write_message(TDS_PACKET_ATTENTION, &[], pkt_sz).await;
                    *slot = None;
                    return Err(CairnError::timeout(format!(
                        "SQL Server query timed out after {}s",
                        io_timeout.as_secs()
                    )));
                }
            },
        };

        let (_, raw_tokens) = match read_res {
            Ok(v) => v,
            Err(err) => {
                *slot = None;
                return Err(err);
            }
        };

        let parsed = match parse_tds_token_stream(&raw_tokens) {
            Ok(p) => p,
            Err(err) => {
                *slot = None;
                return Err(err);
            }
        };

        if let Some(new_sz) = parsed.negotiated_packet_size {
            sess.packet_size = new_sz;
        }
        if let Some(tx) = parsed.tx_descriptor {
            sess.tx_descriptor = tx;
        }
        if let Some(ref db) = parsed.current_database {
            self.set_active_database(db.clone());
        }
        if let Some(err) = map_tds_errors(&parsed.errors) {
            return Err(err);
        }
        Ok(parsed)
    }

    async fn run_batch_cancellable(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<TdsParsedResponse> {
        let mut slot = self.session.lock().await;
        self.run_batch_locked(&mut slot, sql, cancel, DEFAULT_QUERY_IO_TIMEOUT)
            .await
    }
}

#[async_trait]
impl DataSourceDriver for MssqlDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::SqlServer
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let resp = self
            .run_batch_cancellable("SELECT @@VERSION AS server_version", &ctx.cancel)
            .await?;
        let ver = tds_cell_str(&resp, 0, 0)
            .and_then(|s| s.lines().next().map(str::to_string))
            .or_else(|| self.server_version.read().ok().and_then(|g| g.clone()));
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: ver,
            detail: Some(if self.is_read_only() {
                "read-only (ReadOnlyIntent)".to_string()
            } else {
                "read-write".to_string()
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
            let mut slot = self.session.lock().await;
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
impl RelationalDriver for MssqlDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::TSql
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let tables_resp = self
            .run_batch_cancellable(
                "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
                 FROM INFORMATION_SCHEMA.TABLES \
                 ORDER BY TABLE_SCHEMA, TABLE_NAME",
                &ctx.cancel,
            )
            .await?;

        let cols_resp = self
            .run_batch_cancellable(
                "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, IS_NULLABLE, COLUMN_DEFAULT \
                 FROM INFORMATION_SCHEMA.COLUMNS \
                 ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
                &ctx.cancel,
            )
            .await?;

        let idx_resp = self
            .run_batch_cancellable(
                "SELECT s.name, t.name, i.name, i.is_unique, i.is_primary_key, c.name \
                 FROM sys.indexes i \
                 JOIN sys.tables t ON t.object_id = i.object_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                 JOIN sys.columns c ON c.object_id = i.object_id AND c.column_id = ic.column_id \
                 WHERE i.name IS NOT NULL \
                 ORDER BY s.name, t.name, i.name, ic.key_ordinal",
                &ctx.cancel,
            )
            .await
            .ok();

        let fk_resp = self
            .run_batch_cancellable(
                "SELECT ps.name, pt.name, fk.name, rs.name, rt.name, pc.name, rc.name \
                 FROM sys.foreign_keys fk \
                 JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
                 JOIN sys.tables pt ON pt.object_id = fk.parent_object_id \
                 JOIN sys.schemas ps ON ps.schema_id = pt.schema_id \
                 JOIN sys.columns pc ON pc.object_id = pt.object_id AND pc.column_id = fkc.parent_column_id \
                 JOIN sys.tables rt ON rt.object_id = fk.referenced_object_id \
                 JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                 JOIN sys.columns rc ON rc.object_id = rt.object_id AND rc.column_id = fkc.referenced_column_id \
                 ORDER BY ps.name, pt.name, fk.name, fkc.constraint_column_id",
                &ctx.cancel,
            )
            .await
            .ok();

        let mut pk_cols: HashMap<TableKey, Vec<String>> = HashMap::new();
        let mut idx_by_table: HashMap<TableKey, BTreeMap<String, (bool, Vec<String>)>> =
            HashMap::new();
        if let Some(ref ir) = idx_resp {
            for i in 0..ir.rows.len() {
                let (Some(ns), Some(tbl), Some(iname), Some(cname)) = (
                    tds_cell_str(ir, i, 0),
                    tds_cell_str(ir, i, 1),
                    tds_cell_str(ir, i, 2),
                    tds_cell_str(ir, i, 5),
                ) else {
                    continue;
                };
                let is_unique = tds_cell_str(ir, i, 3).is_some_and(|s| s == "true" || s == "1");
                let is_pk = tds_cell_str(ir, i, 4).is_some_and(|s| s == "true" || s == "1");
                if is_pk {
                    pk_cols
                        .entry((ns.clone(), tbl.clone()))
                        .or_default()
                        .push(cname.clone());
                }
                let entry = idx_by_table
                    .entry((ns, tbl))
                    .or_default()
                    .entry(iname)
                    .or_insert_with(|| (is_unique || is_pk, Vec::new()));
                entry.1.push(cname);
            }
        }

        let mut cols_by_table: HashMap<TableKey, Vec<ColumnMeta>> = HashMap::new();
        for i in 0..cols_resp.rows.len() {
            let (Some(ns), Some(tbl), Some(cname)) = (
                tds_cell_str(&cols_resp, i, 0),
                tds_cell_str(&cols_resp, i, 1),
                tds_cell_str(&cols_resp, i, 2),
            ) else {
                continue;
            };
            let dtype = tds_cell_str(&cols_resp, i, 3).unwrap_or_else(|| "nvarchar".to_string());
            let nullable = tds_cell_str(&cols_resp, i, 4)
                .map(|s| s.eq_ignore_ascii_case("YES"))
                .unwrap_or(true);
            let default_expr = tds_cell_str(&cols_resp, i, 5);
            let key = (ns, tbl);
            let is_primary_key = pk_cols
                .get(&key)
                .is_some_and(|pks| pks.iter().any(|p| p == &cname));
            cols_by_table.entry(key).or_default().push(ColumnMeta {
                name: cname,
                data_type: dtype,
                nullable,
                is_primary_key,
                default_expr,
            });
        }

        let mut fk_by_table: FkGroupMap = HashMap::new();
        if let Some(ref fr) = fk_resp {
            for i in 0..fr.rows.len() {
                let (
                    Some(ns),
                    Some(tbl),
                    Some(fk_name),
                    Some(ref_ns),
                    Some(ref_tbl),
                    Some(src_col),
                    Some(ref_col),
                ) = (
                    tds_cell_str(fr, i, 0),
                    tds_cell_str(fr, i, 1),
                    tds_cell_str(fr, i, 2),
                    tds_cell_str(fr, i, 3),
                    tds_cell_str(fr, i, 4),
                    tds_cell_str(fr, i, 5),
                    tds_cell_str(fr, i, 6),
                )
                else {
                    continue;
                };
                let qualified_ref = if ref_ns == ns {
                    ref_tbl
                } else {
                    format!("{ref_ns}.{ref_tbl}")
                };
                let entry = fk_by_table
                    .entry((ns, tbl))
                    .or_default()
                    .entry(fk_name)
                    .or_insert_with(|| (qualified_ref, Vec::new(), Vec::new()));
                entry.1.push(src_col);
                entry.2.push(ref_col);
            }
        }

        let mut ns_map: HashMap<String, Vec<TableMeta>> = HashMap::new();
        for i in 0..tables_resp.rows.len() {
            let (Some(ns), Some(tbl)) = (
                tds_cell_str(&tables_resp, i, 0),
                tds_cell_str(&tables_resp, i, 1),
            ) else {
                continue;
            };
            let raw_type =
                tds_cell_str(&tables_resp, i, 2).unwrap_or_else(|| "BASE TABLE".to_string());
            let key = (ns.clone(), tbl.clone());
            let columns = cols_by_table.remove(&key).unwrap_or_default();
            let indexes: Vec<IndexMeta> = idx_by_table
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
            let kind = if raw_type.to_ascii_uppercase().contains("VIEW") {
                "view".to_string()
            } else {
                "table".to_string()
            };
            ns_map.entry(ns).or_default().push(TableMeta {
                name: tbl,
                kind,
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
        if (self.is_read_only() || ctx.read_only) && !is_tsql_read_only_safe(sql) {
            return Err(CairnError::read_only_violation(
                "SQL Server Read-Only mode blocks write and DDL T-SQL statements",
            ));
        }

        let req_cancel = ctx.cancel.child_token();
        if let Ok(mut map) = self.active_cancels.lock() {
            map.insert(ctx.request_id, req_cancel.clone());
        }

        let started = Instant::now();
        let res = self.run_batch_cancellable(sql, &req_cancel).await;

        if let Ok(mut map) = self.active_cancels.lock() {
            map.remove(&ctx.request_id);
        }

        let parsed = res?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if !parsed.saw_result_set {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: parsed.rows_affected,
                elapsed_ms,
            });
        }

        let fields: Vec<Field> = parsed
            .columns
            .iter()
            .map(|c| Field::new(&c.name, c.col_type.arrow_data_type(), true))
            .collect();
        let summaries: Vec<ColumnSummary> = parsed
            .columns
            .iter()
            .map(|c| ColumnSummary {
                name: c.name.clone(),
                data_type: c.col_type.display_name().to_string(),
                nullable: c.nullable,
            })
            .collect();
        let schema = Arc::new(Schema::new(fields));
        let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;

        for chunk in parsed.rows.chunks(STREAM_BATCH_ROWS) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let batch = build_tds_arrow_batch(&schema, &parsed.columns, chunk)?;
            writer.write_batch(&batch)?;
        }

        let handle = writer.finish()?;
        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns: summaries,
            elapsed_ms,
        })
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
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("dbo");
        let sql = format!(
            "SELECT COLUMN_NAME, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, IS_NULLABLE, COLUMN_DEFAULT \
             FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' \
             ORDER BY ORDINAL_POSITION",
            escape_tsql_str(schema_name),
            escape_tsql_str(table)
        );
        let resp = self.run_batch_cancellable(&sql, &ctx.cancel).await?;
        if resp.rows.is_empty() {
            return Err(CairnError::not_found(format!(
                "SQL Server table `{schema_name}.{table}` not found"
            )));
        }

        let mut lines = Vec::with_capacity(resp.rows.len());
        for i in 0..resp.rows.len() {
            let Some(col) = tds_cell_str(&resp, i, 0) else {
                continue;
            };
            let dtype = tds_cell_str(&resp, i, 1).unwrap_or_else(|| "nvarchar".to_string());
            let max_len = tds_cell_str(&resp, i, 2).and_then(|s| s.parse::<i64>().ok());
            let nullable = tds_cell_str(&resp, i, 3)
                .map(|s| s.eq_ignore_ascii_case("YES"))
                .unwrap_or(true);
            let def = tds_cell_str(&resp, i, 4);

            let full_type = match max_len {
                Some(-1) => format!("{dtype}(MAX)"),
                Some(n) if n > 0 => format!("{dtype}({n})"),
                _ => dtype,
            };
            let mut line = format!("    {} {full_type}", quote_tsql_ident(&col));
            if !nullable {
                line.push_str(" NOT NULL");
            }
            if let Some(d) = def {
                let _ = write!(&mut line, " DEFAULT {d}");
            }
            lines.push(line);
        }

        Ok(format!(
            "CREATE TABLE {}.{} (\n{}\n);",
            quote_tsql_ident(schema_name),
            quote_tsql_ident(table),
            lines.join(",\n")
        ))
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        // Drop cached TDS session so next query reconnects with updated LOGIN7 ReadOnlyIntent.
        let mut slot = self.session.lock().await;
        drop(slot.take());
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let resp = self
            .run_batch_cancellable(
                "SELECT name FROM sys.databases WHERE state = 0 ORDER BY name",
                &ctx.cancel,
            )
            .await?;
        let mut dbs = Vec::with_capacity(resp.rows.len());
        for i in 0..resp.rows.len() {
            if let Some(name) = tds_cell_str(&resp, i, 0) {
                dbs.push(name);
            }
        }
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "SQL Server database name cannot be empty",
            ));
        }
        let cancel = CancellationToken::new();
        let _ = self
            .run_batch_cancellable(&format!("USE {}", quote_tsql_ident(trimmed)), &cancel)
            .await?;
        self.set_active_database(trimmed.to_string());
        Ok(())
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let resp = self
            .run_batch_cancellable(
                "SELECT CAST(r.session_id AS VARCHAR(16)), \
                        COALESCE(s.login_name, ''), \
                        COALESCE(c.client_net_address, ''), \
                        COALESCE(DB_NAME(r.database_id), ''), \
                        COALESCE(r.command, ''), \
                        COALESCE(r.status, ''), \
                        CAST(r.total_elapsed_time AS BIGINT), \
                        COALESCE(t.text, '') \
                 FROM sys.dm_exec_requests r \
                 JOIN sys.dm_exec_sessions s ON s.session_id = r.session_id \
                 LEFT JOIN sys.dm_exec_connections c ON c.session_id = r.session_id \
                 OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t \
                 WHERE r.session_id <> @@SPID",
                &ctx.cancel,
            )
            .await?;

        let mut out = Vec::with_capacity(resp.rows.len());
        for i in 0..resp.rows.len() {
            let id = tds_cell_str(&resp, i, 0).unwrap_or_default();
            let user = tds_cell_str(&resp, i, 1).filter(|s| !s.is_empty());
            let host = tds_cell_str(&resp, i, 2).filter(|s| !s.is_empty());
            let database = tds_cell_str(&resp, i, 3).filter(|s| !s.is_empty());
            let command = tds_cell_str(&resp, i, 4).filter(|s| !s.is_empty());
            let state = tds_cell_str(&resp, i, 5).filter(|s| !s.is_empty());
            let duration_ms = tds_cell_str(&resp, i, 6).and_then(|s| s.parse::<u64>().ok());
            let info = tds_cell_str(&resp, i, 7)
                .filter(|s| !s.is_empty())
                .map(|q| Redactor::redact(&q));
            out.push(ServerProcessEntry {
                id,
                user,
                host,
                database,
                command,
                state,
                duration_ms,
                info,
            });
        }
        Ok(out)
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_read_only() || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "SQL Server KILL is blocked in read-only mode",
            ));
        }
        let spid = process_id.trim().parse::<i32>().map_err(|_| {
            CairnError::invalid_input(format!("invalid SQL Server SPID `{process_id}`"))
        })?;
        if spid <= 0 {
            return Err(CairnError::invalid_input(
                "SQL Server SPID must be a positive integer",
            ));
        }
        let _ = self
            .run_batch_cancellable(&format!("KILL {spid}"), &ctx.cancel)
            .await?;
        Ok(true)
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let resp = self
            .run_batch_cancellable(
                "SELECT (SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE is_user_process = 1), \
                        (SELECT COUNT(*) FROM sys.dm_exec_requests WHERE session_id > 50), \
                        (SELECT COUNT(*) FROM sys.databases WHERE state = 0)",
                &ctx.cancel,
            )
            .await?;
        let sessions = tds_cell_str(&resp, 0, 0).unwrap_or_else(|| "0".to_string());
        let requests = tds_cell_str(&resp, 0, 1).unwrap_or_else(|| "0".to_string());
        let databases = tds_cell_str(&resp, 0, 2).unwrap_or_else(|| "0".to_string());
        let db = self.active_database();

        Ok(ServerMetricsSnapshot {
            engine: EngineId::SqlServer,
            summary: format!("SQL Server `{db}` ({sessions} sessions, {requests} active requests)"),
            metrics: vec![
                ServerMetricItem {
                    key: "user_sessions".to_string(),
                    label: "User Sessions".to_string(),
                    value: sessions,
                    unit: None,
                    category: "connections".to_string(),
                },
                ServerMetricItem {
                    key: "active_requests".to_string(),
                    label: "Active Requests".to_string(),
                    value: requests,
                    unit: None,
                    category: "throughput".to_string(),
                },
                ServerMetricItem {
                    key: "online_databases".to_string(),
                    label: "Online Databases".to_string(),
                    value: databases,
                    unit: None,
                    category: "storage".to_string(),
                },
            ],
            collected_at_ms: now_epoch_ms(),
        })
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        _analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let cleaned = crate::strip_leading_explain_prefix(sql);
        let mut slot = self.session.lock().await;
        self.run_batch_locked(
            &mut slot,
            "SET SHOWPLAN_XML ON",
            &ctx.cancel,
            Duration::from_secs(15),
        )
        .await?;
        let plan_res = self
            .run_batch_locked(&mut slot, cleaned, &ctx.cancel, DEFAULT_QUERY_IO_TIMEOUT)
            .await;
        if slot.is_some()
            && self
                .run_batch_locked(
                    &mut slot,
                    "SET SHOWPLAN_XML OFF",
                    &CancellationToken::new(),
                    Duration::from_secs(5),
                )
                .await
                .is_err()
        {
            *slot = None;
        }
        drop(slot);
        let resp = plan_res?;
        let mut chunks = Vec::with_capacity(resp.rows.len());
        for i in 0..resp.rows.len() {
            if let Some(cell) = tds_cell_str(&resp, i, 0) {
                chunks.push(cell);
            }
        }
        let raw = chunks.join("\n");
        Ok(parse_text_explain_plan(
            &raw,
            EngineId::SqlServer,
            SqlDialect::TSql,
            false,
        ))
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
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("dbo");
        let qualified = format!(
            "{}.{}",
            quote_tsql_ident(schema_name),
            quote_tsql_ident(table)
        );
        let exact_row_count = self
            .run_batch_cancellable(&format!("SELECT COUNT(*) FROM {qualified}"), &ctx.cancel)
            .await
            .ok()
            .and_then(|r| tds_cell_str(&r, 0, 0))
            .and_then(|s| s.parse::<u64>().ok());

        let size_sql = format!(
            "SELECT SUM(CASE WHEN index_id IN (0, 1) THEN used_page_count ELSE 0 END) * 8192, \
                    SUM(CASE WHEN index_id > 1 THEN used_page_count ELSE 0 END) * 8192, \
                    SUM(used_page_count) * 8192 \
             FROM sys.dm_db_partition_stats ps \
             JOIN sys.tables t ON t.object_id = ps.object_id \
             JOIN sys.schemas s ON s.schema_id = t.schema_id \
             WHERE s.name = '{}' AND t.name = '{}'",
            escape_tsql_str(schema_name),
            escape_tsql_str(table)
        );
        let size_resp = self
            .run_batch_cancellable(&size_sql, &ctx.cancel)
            .await
            .ok();
        let data_size_bytes = size_resp
            .as_ref()
            .and_then(|r| tds_cell_str(r, 0, 0))
            .and_then(|s| s.parse::<u64>().ok());
        let index_size_bytes = size_resp
            .as_ref()
            .and_then(|r| tds_cell_str(r, 0, 1))
            .and_then(|s| s.parse::<u64>().ok());
        let total_size_bytes = size_resp
            .as_ref()
            .and_then(|r| tds_cell_str(r, 0, 2))
            .and_then(|s| s.parse::<u64>().ok());
        let ddl = self.get_table_ddl(ctx, Some(schema_name), table).await.ok();

        Ok(TableInfoSummary {
            table_name: table.to_string(),
            namespace: Some(schema_name.to_string()),
            table_type: "table".to_string(),
            exact_row_count,
            data_size_bytes,
            index_size_bytes,
            total_size_bytes,
            engine_name: Some("Microsoft SQL Server".to_string()),
            collation: None,
            comment: None,
            parent_table: None,
            ddl,
        })
    }
}
