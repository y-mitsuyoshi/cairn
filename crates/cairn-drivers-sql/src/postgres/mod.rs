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
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, ForeignKeyMeta, HealthStatus,
    IndexMeta, Paradigm, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SecretString, SqlDialect, TableMeta,
};
use futures_util::TryStreamExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::types::Type;
use tokio_postgres::{CancelToken, Client, NoTls, Row};
use tokio_postgres_rustls::MakeRustlsConnect;
use uuid::Uuid;

use crate::ssh::SshTunnelHandle;
use crate::tls::{build_rustls_config, ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const STREAM_BATCH_ROWS: usize = 4_096;

type TableKey = (String, String);
type FkGroupMap = HashMap<TableKey, BTreeMap<String, (String, Vec<String>, Vec<String>)>>;

/// SQL command applied immediately on session connect when Read-Only mode is enabled.
pub const POSTGRES_READ_ONLY_SQL: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";
/// SQL command applied when dynamically disabling Read-Only mode on a session.
pub const POSTGRES_READ_WRITE_SQL: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE";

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

fn make_rustls_stream_connect(
    cfg: rustls::ClientConfig,
    host: &str,
) -> <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::TlsConnect {
    let mut m = MakeRustlsConnect::new(cfg);
    let Ok(tls_connect) =
        <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(&mut m, host);
    tls_connect
}

/// Pure-Rust async PostgreSQL driver.
pub struct PostgresDriver {
    client: Arc<Client>,
    cancel_token: CancelToken,
    tls_for_cancel: Option<rustls::ClientConfig>,
    tls_hostname: String,
    tunnel_local_addr: Option<SocketAddr>,
    active_requests: Arc<Mutex<HashMap<Uuid, CancelToken>>>,
    tunnel: AsyncMutex<Option<SshTunnelHandle>>,
    conn_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
}

impl PostgresDriver {
    /// Connect to PostgreSQL directly or via an active `SshTunnelHandle`.
    ///
    /// When connecting over an SSH tunnel with TLS enabled, TCP connects to the loopback
    /// tunnel endpoint while `rustls` validates SNI and server certificates against `opts.host`.
    pub async fn connect(
        opts: PostgresConnectOptions,
        tunnel: Option<SshTunnelHandle>,
    ) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let tunnel_local_addr = tunnel.as_ref().map(SshTunnelHandle::local_addr);
        let tls_hostname = opts.host.clone();

        let mut pg_cfg = tokio_postgres::Config::new();
        pg_cfg.host(&opts.host);
        pg_cfg.port(opts.port);
        pg_cfg.dbname(&opts.database);
        pg_cfg.user(&opts.username);
        if let Some(pw) = &opts.password {
            pg_cfg.password(pw.expose());
        }
        pg_cfg.application_name("cairn");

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
            tls_hostname,
            tunnel_local_addr,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            tunnel: AsyncMutex::new(tunnel),
            conn_task: Mutex::new(Some(conn_task)),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    async fn send_cancel(
        cancel_token: CancelToken,
        tls_cfg: Option<rustls::ClientConfig>,
        tls_hostname: String,
        tunnel_local_addr: Option<SocketAddr>,
    ) {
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
    }

    /// Dynamically apply PostgreSQL session read-only / read-write transaction characteristics.
    pub async fn apply_read_only(&self, read_only: bool) -> CairnResult<()> {
        let sql = if read_only {
            POSTGRES_READ_ONLY_SQL
        } else {
            POSTGRES_READ_WRITE_SQL
        };
        self.client.batch_execute(sql).await.map_err(map_pg_error)?;
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    /// Reconstruct DDL for a PostgreSQL table, view, or materialized view.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("public");

        let rel_row = self
            .client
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

        let qualified = format!(
            "\"{}\".\"{}\"",
            schema_name.replace('"', "\"\""),
            table.replace('"', "\"\"")
        );

        if relkind == "v" {
            let def = viewdef.unwrap_or_default();
            return Ok(format!("CREATE VIEW {qualified} AS\n{def}"));
        }
        if relkind == "m" {
            let def = viewdef.unwrap_or_default();
            return Ok(format!("CREATE MATERIALIZED VIEW {qualified} AS\n{def}"));
        }

        let col_rows = self
            .client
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

        let con_rows = self
            .client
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

        let idx_rows = self
            .client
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
    for i in 0..ndim_u {
        let base = 12 + i * 8;
        let dim_len = i32::from_be_bytes([raw[base], raw[base + 1], raw[base + 2], raw[base + 3]]);
        if dim_len < 0 {
            return Err(format!(
                "negative PG binary array dimension length: {dim_len}"
            ));
        }
        dims.push(dim_len as usize);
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

/// Pure-Rust decoder from PostgreSQL Extended Query Protocol binary wire bytes into
/// canonical lossless UTF-8 display strings.
pub fn decode_pg_binary_to_string(ty: &Type, raw: &[u8]) -> Result<String, String> {
    if is_pg_array_type(ty) {
        return decode_pg_array(raw);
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
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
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

        // Query tables, partitioned tables, views, and materialized views uniformly via pg_class.
        let table_rows = self
            .client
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

        let col_rows = self
            .client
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
        let idx_rows = self
            .client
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
        let fk_rows = self
            .client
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
        let tls_host = self.tls_hostname.clone();
        let tunnel_addr = self.tunnel_local_addr;
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_token_ctx.cancelled() => {
                    Self::send_cancel(pg_cancel, tls_cancel, tls_host, tunnel_addr).await;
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
}
