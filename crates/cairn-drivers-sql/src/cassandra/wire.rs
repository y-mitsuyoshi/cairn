//! Pure-Rust Apache Cassandra / ScyllaDB CQL Binary Protocol v4 (`0x04` / `0x84`) codec.
//!
//! Zero external driver crates, zero `unsafe`, zero `.unwrap()`/`.expect()` in production code.
//! Supports:
//! - 9-byte CQL v4 frame encoding/decoding with 64 MiB frame safety limit.
//! - `STARTUP`, `AUTHENTICATE` / `AUTH_RESPONSE` (zeroized SASL PLAIN), `READY`, `AUTH_SUCCESS`.
//! - `QUERY` with `PAGE_SIZE` and `PAGING_STATE` streaming pagination.
//! - Full CQL v4 `RESULT` (`Void`, `Rows`, `SetKeyspace`, `SchemaChange`) and `ERROR` decoding.
//! - Lossless decoding of all standard CQL types (`int`, `bigint`, `smallint`, `tinyint`, `varint`,
//!   `decimal`, `float`, `double`, `boolean`, `counter`, `ascii`, `varchar`/`text`, `uuid`,
//!   `timeuuid`, `timestamp`, `date`, `time`, `duration`, `inet`, `blob`, `list`, `set`, `map`,
//!   `tuple`, `udt`).

use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};

use arrow_schema::DataType;
use cairn_core::{CairnError, CairnResult, SecretString};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const CQL_VERSION_REQUEST: u8 = 0x04;
pub const CQL_VERSION_RESPONSE: u8 = 0x84;
pub const MAX_CQL_FRAME_BYTES: usize = 64 * 1024 * 1024;
const MAX_CQL_TYPE_DEPTH: usize = 16;
const MAX_CQL_COLUMNS: usize = 65_535;
const MAX_CQL_ROWS: usize = 1_048_576;
const MAX_CQL_VARINT_BYTES: usize = 512;
const MAX_CQL_DECIMAL_SCALE: u32 = 1_000;

// CQL v4 frame header flags
pub const CQL_FLAG_COMPRESSION: u8 = 0x01;
pub const CQL_FLAG_TRACING: u8 = 0x02;
pub const CQL_FLAG_CUSTOM_PAYLOAD: u8 = 0x04;
pub const CQL_FLAG_WARNING: u8 = 0x08;

// CQL v4 opcodes
pub const OP_ERROR: u8 = 0x00;
pub const OP_STARTUP: u8 = 0x01;
pub const OP_READY: u8 = 0x02;
pub const OP_AUTHENTICATE: u8 = 0x03;
pub const OP_QUERY: u8 = 0x07;
pub const OP_RESULT: u8 = 0x08;
pub const OP_AUTH_CHALLENGE: u8 = 0x0E;
pub const OP_AUTH_RESPONSE: u8 = 0x0F;
pub const OP_AUTH_SUCCESS: u8 = 0x10;

// CQL consistency levels
pub const CONSISTENCY_ONE: u16 = 0x0001;
pub const CONSISTENCY_QUORUM: u16 = 0x0004;
pub const CONSISTENCY_LOCAL_QUORUM: u16 = 0x0006;
pub const CONSISTENCY_LOCAL_ONE: u16 = 0x000A;

// CQL QUERY flags
const QUERY_FLAG_PAGE_SIZE: u8 = 0x04;
const QUERY_FLAG_PAGING_STATE: u8 = 0x08;

// CQL ROWS metadata flags
const ROWS_FLAG_GLOBAL_TABLES_SPEC: i32 = 0x0001;
const ROWS_FLAG_HAS_MORE_PAGES: i32 = 0x0002;
const ROWS_FLAG_NO_METADATA: i32 = 0x0004;

/// Decoded raw CQL v4 wire frame.
#[derive(Debug, Clone)]
pub struct CqlFrame {
    pub version: u8,
    pub flags: u8,
    pub stream_id: i16,
    pub opcode: u8,
    pub body: Vec<u8>,
}

/// CQL v4 column data type descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CqlType {
    Custom(String),
    Ascii,
    Bigint,
    Blob,
    Boolean,
    Counter,
    Decimal,
    Double,
    Float,
    Int,
    Text,
    Timestamp,
    Uuid,
    Varchar,
    Varint,
    Timeuuid,
    Inet,
    Date,
    Time,
    Smallint,
    Tinyint,
    Duration,
    List(Box<CqlType>),
    Map(Box<CqlType>, Box<CqlType>),
    Set(Box<CqlType>),
    Udt {
        keyspace: String,
        name: String,
        fields: Vec<(String, CqlType)>,
    },
    Tuple(Vec<CqlType>),
}

impl CqlType {
    pub fn display_name(&self) -> String {
        match self {
            Self::Custom(c) => format!("custom({c})"),
            Self::Ascii => "ascii".to_string(),
            Self::Bigint => "bigint".to_string(),
            Self::Blob => "blob".to_string(),
            Self::Boolean => "boolean".to_string(),
            Self::Counter => "counter".to_string(),
            Self::Decimal => "decimal".to_string(),
            Self::Double => "double".to_string(),
            Self::Float => "float".to_string(),
            Self::Int => "int".to_string(),
            Self::Text | Self::Varchar => "text".to_string(),
            Self::Timestamp => "timestamp".to_string(),
            Self::Uuid => "uuid".to_string(),
            Self::Varint => "varint".to_string(),
            Self::Timeuuid => "timeuuid".to_string(),
            Self::Inet => "inet".to_string(),
            Self::Date => "date".to_string(),
            Self::Time => "time".to_string(),
            Self::Smallint => "smallint".to_string(),
            Self::Tinyint => "tinyint".to_string(),
            Self::Duration => "duration".to_string(),
            Self::List(inner) => format!("list<{}>", inner.display_name()),
            Self::Set(inner) => format!("set<{}>", inner.display_name()),
            Self::Map(k, v) => format!("map<{}, {}>", k.display_name(), v.display_name()),
            Self::Udt { name, .. } => name.clone(),
            Self::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(Self::display_name).collect();
                format!("tuple<{}>", parts.join(", "))
            }
        }
    }

    pub fn arrow_data_type(&self) -> DataType {
        match self {
            Self::Boolean => DataType::Boolean,
            Self::Tinyint | Self::Smallint | Self::Int => DataType::Int32,
            Self::Bigint | Self::Counter => DataType::Int64,
            Self::Float | Self::Double => DataType::Float64,
            Self::Blob => DataType::Binary,
            _ => DataType::Utf8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CqlColumnSpec {
    pub keyspace: String,
    pub table: String,
    pub name: String,
    pub col_type: CqlType,
}

#[derive(Debug, Clone)]
pub struct CqlRowsPage {
    pub columns: Vec<CqlColumnSpec>,
    pub paging_state: Option<Vec<u8>>,
    pub rows: Vec<Vec<Option<Vec<u8>>>>,
}

#[derive(Debug, Clone)]
pub enum CqlResult {
    Void,
    Rows(CqlRowsPage),
    SetKeyspace(String),
    SchemaChange,
    Prepared,
}

#[derive(Debug, Clone)]
pub struct CqlWireError {
    pub code: i32,
    pub message: String,
}

impl CqlWireError {
    pub fn into_cairn_error(self) -> CairnError {
        match self.code {
            0x0100 | 0x2100 => CairnError::auth_failed(format!(
                "Cassandra auth error (0x{:04x}): {}",
                self.code, self.message
            )),
            0x1100 | 0x1200 | 0x1300 => CairnError::timeout(format!(
                "Cassandra timeout (0x{:04x}): {}",
                self.code, self.message
            )),
            _ => CairnError::protocol(format!(
                "Cassandra error (0x{:04x}): {}",
                self.code, self.message
            )),
        }
    }
}

/// Write a single CQL v4 request frame.
pub async fn write_cql_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    stream_id: i16,
    opcode: u8,
    body: &[u8],
) -> CairnResult<()> {
    let body_len = u32::try_from(body.len())
        .map_err(|_| CairnError::protocol("CQL frame body exceeds u32::MAX"))?;
    let mut header = [0u8; 9];
    header[0] = CQL_VERSION_REQUEST;
    header[1] = 0x00;
    header[2..4].copy_from_slice(&stream_id.to_be_bytes());
    header[4] = opcode;
    header[5..9].copy_from_slice(&body_len.to_be_bytes());
    writer
        .write_all(&header)
        .await
        .map_err(|e| CairnError::network(format!("CQL frame header write failed: {e}")))?;
    if !body.is_empty() {
        writer
            .write_all(body)
            .await
            .map_err(|e| CairnError::network(format!("CQL frame body write failed: {e}")))?;
    }
    writer
        .flush()
        .await
        .map_err(|e| CairnError::network(format!("CQL frame flush failed: {e}")))?;
    Ok(())
}

/// Read a single CQL v4 response frame with 64 MiB safety cap and strip flag-prefixed body sections.
pub async fn read_cql_frame<R: AsyncRead + Unpin>(reader: &mut R) -> CairnResult<CqlFrame> {
    let mut header = [0u8; 9];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|e| CairnError::network(format!("CQL frame header read failed: {e}")))?;
    let version = header[0];
    let flags = header[1];
    let stream_id = i16::from_be_bytes([header[2], header[3]]);
    let opcode = header[4];
    let len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if version != CQL_VERSION_RESPONSE {
        return Err(CairnError::protocol(format!(
            "unexpected CQL response frame version 0x{version:02x} (expected 0x{CQL_VERSION_RESPONSE:02x})"
        )));
    }
    if (flags & CQL_FLAG_COMPRESSION) != 0 {
        return Err(CairnError::protocol(
            "compressed CQL response frames are not supported without compression negotiation",
        ));
    }
    if len > MAX_CQL_FRAME_BYTES {
        return Err(CairnError::protocol(format!(
            "CQL response frame size ({len} bytes) exceeds 64 MiB safety limit"
        )));
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut body)
            .await
            .map_err(|e| CairnError::network(format!("CQL frame body read failed: {e}")))?;
    }

    // Per Apache Cassandra Native Protocol v4 §2.2, body prefixes appear in strict order:
    // TRACING (16-byte UUID), CUSTOM_PAYLOAD ([bytes map]), WARNING ([string list]).
    let prefix_flags = CQL_FLAG_TRACING | CQL_FLAG_CUSTOM_PAYLOAD | CQL_FLAG_WARNING;
    let prefix_len = if (flags & prefix_flags) != 0 {
        let mut cur = CqlCursor::new(&body);
        if (flags & CQL_FLAG_TRACING) != 0 {
            let _ = cur.take(16)?;
        }
        if (flags & CQL_FLAG_CUSTOM_PAYLOAD) != 0 {
            let pair_count = usize::from(cur.read_u16()?);
            for _ in 0..pair_count {
                let _key = cur.read_string()?;
                let _val = cur.read_bytes_opt()?;
            }
        }
        if (flags & CQL_FLAG_WARNING) != 0 {
            let warn_count = usize::from(cur.read_u16()?);
            for _ in 0..warn_count {
                let _warning = cur.read_string()?;
            }
        }
        cur.pos
    } else {
        0
    };
    if prefix_len > 0 {
        body.drain(..prefix_len);
    }

    Ok(CqlFrame {
        version,
        flags,
        stream_id,
        opcode,
        body,
    })
}

/// Encode `STARTUP` frame body (`{"CQL_VERSION": "3.0.0"}`).
pub fn encode_startup_body() -> Vec<u8> {
    let mut buf = Vec::with_capacity(32);
    buf.extend_from_slice(&1u16.to_be_bytes());
    write_cql_string(&mut buf, "CQL_VERSION");
    write_cql_string(&mut buf, "3.0.0");
    buf
}

/// Encode `AUTH_RESPONSE` body using zeroized SASL PLAIN (`\0user\0password`).
pub fn encode_sasl_plain_auth_response(
    username: &str,
    password: Option<&SecretString>,
) -> CairnResult<Zeroizing<Vec<u8>>> {
    let pw = password.map(SecretString::expose).unwrap_or("");
    let token_len = 1 + username.len() + 1 + pw.len();
    let token_len_i32 = i32::try_from(token_len)
        .map_err(|_| CairnError::invalid_input("Cassandra SASL PLAIN payload too large"))?;
    let mut buf = Zeroizing::new(Vec::with_capacity(4 + token_len));
    buf.extend_from_slice(&token_len_i32.to_be_bytes());
    buf.push(0);
    buf.extend_from_slice(username.as_bytes());
    buf.push(0);
    buf.extend_from_slice(pw.as_bytes());
    Ok(buf)
}

/// Encode `QUERY` frame body with consistency, page size, and optional paging state.
pub fn encode_query_body(
    cql: &str,
    consistency: u16,
    page_size: Option<i32>,
    paging_state: Option<&[u8]>,
) -> CairnResult<Vec<u8>> {
    let cql_len = i32::try_from(cql.len())
        .map_err(|_| CairnError::invalid_input("CQL statement exceeds protocol length limit"))?;
    let mut buf = Vec::with_capacity(16 + cql.len() + paging_state.map_or(0, |s| s.len() + 4));
    buf.extend_from_slice(&cql_len.to_be_bytes());
    buf.extend_from_slice(cql.as_bytes());
    buf.extend_from_slice(&consistency.to_be_bytes());

    let mut flags = 0u8;
    if page_size.is_some() {
        flags |= QUERY_FLAG_PAGE_SIZE;
    }
    if paging_state.is_some() {
        flags |= QUERY_FLAG_PAGING_STATE;
    }
    buf.push(flags);

    if let Some(ps) = page_size {
        buf.extend_from_slice(&ps.to_be_bytes());
    }
    if let Some(state) = paging_state {
        let state_len = i32::try_from(state.len())
            .map_err(|_| CairnError::protocol("CQL paging state exceeds i32::MAX"))?;
        buf.extend_from_slice(&state_len.to_be_bytes());
        buf.extend_from_slice(state);
    }
    Ok(buf)
}

fn write_cql_string(buf: &mut Vec<u8>, s: &str) {
    let len = u16::try_from(s.len()).unwrap_or(u16::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(&s.as_bytes()[..usize::from(len)]);
}

/// Cursor helper for bounds-checked big-endian CQL binary decoding.
pub struct CqlCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CqlCursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> CairnResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| CairnError::protocol("CQL wire offset overflow"))?;
        if end > self.bytes.len() {
            return Err(CairnError::protocol(format!(
                "truncated CQL frame: need {n} bytes at offset {}, len={}",
                self.pos,
                self.bytes.len()
            )));
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn read_u16(&mut self) -> CairnResult<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn read_i32(&mut self) -> CairnResult<i32> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_string(&mut self) -> CairnResult<String> {
        let len = usize::from(self.read_u16()?);
        let b = self.take(len)?;
        std::str::from_utf8(b)
            .map(str::to_string)
            .map_err(|e| CairnError::protocol(format!("invalid UTF-8 in CQL string: {e}")))
    }

    pub fn read_bytes_opt(&mut self) -> CairnResult<Option<Vec<u8>>> {
        let len = self.read_i32()?;
        if len < 0 {
            return Ok(None);
        }
        let b = self.take(len as usize)?;
        Ok(Some(b.to_vec()))
    }

    pub fn read_type(&mut self, depth: usize) -> CairnResult<CqlType> {
        if depth > MAX_CQL_TYPE_DEPTH {
            return Err(CairnError::protocol(
                "CQL nested type depth exceeded safety limit",
            ));
        }
        let id = self.read_u16()?;
        match id {
            0x0000 => Ok(CqlType::Custom(self.read_string()?)),
            0x0001 => Ok(CqlType::Ascii),
            0x0002 => Ok(CqlType::Bigint),
            0x0003 => Ok(CqlType::Blob),
            0x0004 => Ok(CqlType::Boolean),
            0x0005 => Ok(CqlType::Counter),
            0x0006 => Ok(CqlType::Decimal),
            0x0007 => Ok(CqlType::Double),
            0x0008 => Ok(CqlType::Float),
            0x0009 => Ok(CqlType::Int),
            0x000A => Ok(CqlType::Text),
            0x000B => Ok(CqlType::Timestamp),
            0x000C => Ok(CqlType::Uuid),
            0x000D => Ok(CqlType::Varchar),
            0x000E => Ok(CqlType::Varint),
            0x000F => Ok(CqlType::Timeuuid),
            0x0010 => Ok(CqlType::Inet),
            0x0011 => Ok(CqlType::Date),
            0x0012 => Ok(CqlType::Time),
            0x0013 => Ok(CqlType::Smallint),
            0x0014 => Ok(CqlType::Tinyint),
            0x0015 => Ok(CqlType::Duration),
            0x0020 => Ok(CqlType::List(Box::new(self.read_type(depth + 1)?))),
            0x0021 => {
                let k = self.read_type(depth + 1)?;
                let v = self.read_type(depth + 1)?;
                Ok(CqlType::Map(Box::new(k), Box::new(v)))
            }
            0x0022 => Ok(CqlType::Set(Box::new(self.read_type(depth + 1)?))),
            0x0030 => {
                let keyspace = self.read_string()?;
                let name = self.read_string()?;
                let count = usize::from(self.read_u16()?);
                let mut fields = Vec::with_capacity(count.min(256));
                for _ in 0..count {
                    let fname = self.read_string()?;
                    let fty = self.read_type(depth + 1)?;
                    fields.push((fname, fty));
                }
                Ok(CqlType::Udt {
                    keyspace,
                    name,
                    fields,
                })
            }
            0x0031 => {
                let count = usize::from(self.read_u16()?);
                let mut elems = Vec::with_capacity(count.min(256));
                for _ in 0..count {
                    elems.push(self.read_type(depth + 1)?);
                }
                Ok(CqlType::Tuple(elems))
            }
            other => Err(CairnError::protocol(format!(
                "unsupported CQL wire type id: 0x{other:04x}"
            ))),
        }
    }
}

/// Decode a CQL `ERROR (0x00)` frame body.
pub fn decode_error_body(body: &[u8]) -> CairnResult<CqlWireError> {
    let mut cur = CqlCursor::new(body);
    let code = cur.read_i32()?;
    let message = cur.read_string()?;
    Ok(CqlWireError { code, message })
}

/// Decode a CQL `RESULT (0x08)` frame body.
pub fn decode_result_body(body: &[u8]) -> CairnResult<CqlResult> {
    let mut cur = CqlCursor::new(body);
    let kind = cur.read_i32()?;
    match kind {
        0x0001 => Ok(CqlResult::Void),
        0x0002 => {
            let flags = cur.read_i32()?;
            let col_count_i32 = cur.read_i32()?;
            if col_count_i32 < 0 {
                return Err(CairnError::protocol("negative CQL column count"));
            }
            let col_count = col_count_i32 as usize;
            if col_count > MAX_CQL_COLUMNS {
                return Err(CairnError::protocol(format!(
                    "CQL column count ({col_count}) exceeds {MAX_CQL_COLUMNS} safety limit"
                )));
            }
            let paging_state = if (flags & ROWS_FLAG_HAS_MORE_PAGES) != 0 {
                cur.read_bytes_opt()?
            } else {
                None
            };

            let mut columns = Vec::with_capacity(col_count.min(1024));
            if (flags & ROWS_FLAG_NO_METADATA) == 0 {
                let global_spec = if (flags & ROWS_FLAG_GLOBAL_TABLES_SPEC) != 0 {
                    Some((cur.read_string()?, cur.read_string()?))
                } else {
                    None
                };
                for _ in 0..col_count {
                    let (ks, tbl) = match &global_spec {
                        Some((gks, gtbl)) => (gks.clone(), gtbl.clone()),
                        None => (cur.read_string()?, cur.read_string()?),
                    };
                    let name = cur.read_string()?;
                    let col_type = cur.read_type(0)?;
                    columns.push(CqlColumnSpec {
                        keyspace: ks,
                        table: tbl,
                        name,
                        col_type,
                    });
                }
            }

            let rows_count_i32 = cur.read_i32()?;
            if rows_count_i32 < 0 {
                return Err(CairnError::protocol("negative CQL rows count"));
            }
            let rows_count = rows_count_i32 as usize;
            if rows_count > MAX_CQL_ROWS {
                return Err(CairnError::protocol(format!(
                    "CQL rows count ({rows_count}) exceeds {MAX_CQL_ROWS} safety limit"
                )));
            }
            let remaining_bytes = body.len().saturating_sub(cur.pos);
            if rows_count > 0 {
                if col_count == 0 {
                    return Err(CairnError::protocol(format!(
                        "invalid CQL ROWS frame: {rows_count} rows declared with 0 columns"
                    )));
                }
                let min_bytes = rows_count
                    .checked_mul(col_count)
                    .and_then(|cells| cells.checked_mul(4));
                if min_bytes.is_none_or(|need| need > remaining_bytes) {
                    return Err(CairnError::protocol(format!(
                        "truncated CQL ROWS frame: {rows_count}x{col_count} cells cannot fit in {remaining_bytes} remaining bytes"
                    )));
                }
            }
            let mut rows = Vec::with_capacity(rows_count.min(8_192));
            for _ in 0..rows_count {
                let mut row = Vec::with_capacity(col_count.min(1024));
                for _ in 0..col_count {
                    row.push(cur.read_bytes_opt()?);
                }
                rows.push(row);
            }

            Ok(CqlResult::Rows(CqlRowsPage {
                columns,
                paging_state,
                rows,
            }))
        }
        0x0003 => Ok(CqlResult::SetKeyspace(cur.read_string()?)),
        0x0004 => Ok(CqlResult::Prepared),
        0x0005 => Ok(CqlResult::SchemaChange),
        other => Err(CairnError::protocol(format!(
            "unsupported CQL RESULT kind: 0x{other:04x}"
        ))),
    }
}

/// Convert UNIX epoch days to civil Gregorian `(year, month, day)`.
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

/// Decode arbitrary-precision two's-complement big-endian signed integer (`varint`) to base-10 text.
pub fn decode_cql_varint(raw: &[u8]) -> CairnResult<String> {
    if raw.is_empty() {
        return Err(CairnError::protocol("empty CQL varint payload"));
    }
    if raw.len() > MAX_CQL_VARINT_BYTES {
        return Err(CairnError::protocol(format!(
            "CQL varint byte length ({}) exceeds {MAX_CQL_VARINT_BYTES}-byte safety limit",
            raw.len()
        )));
    }
    let negative = (raw[0] & 0x80) != 0;
    let mut mag = raw.to_vec();
    if negative {
        // Two's complement negation: invert bits and add 1.
        for b in &mut mag {
            *b = !*b;
        }
        let mut carry = 1u16;
        for b in mag.iter_mut().rev() {
            let sum = u16::from(*b) + carry;
            *b = (sum & 0xFF) as u8;
            carry = sum >> 8;
        }
        if carry > 0 {
            mag.insert(0, carry as u8);
        }
    }

    // Repeated base-10 division on big-endian magnitude bytes.
    let mut digits = Vec::new();
    while mag.iter().any(|&b| b != 0) {
        let mut rem = 0u16;
        for b in &mut mag {
            let val = (rem << 8) | u16::from(*b);
            *b = (val / 10) as u8;
            rem = val % 10;
        }
        digits.push((b'0' + rem as u8) as char);
    }
    if digits.is_empty() {
        return Ok("0".to_string());
    }
    digits.reverse();
    let mut out = String::with_capacity(digits.len() + usize::from(negative));
    if negative {
        out.push('-');
    }
    for ch in digits {
        out.push(ch);
    }
    Ok(out)
}

fn decode_cql_decimal(raw: &[u8]) -> CairnResult<String> {
    if raw.len() < 5 {
        return Err(CairnError::protocol("truncated CQL decimal payload"));
    }
    let scale = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    if scale.unsigned_abs() > MAX_CQL_DECIMAL_SCALE {
        return Err(CairnError::protocol(format!(
            "CQL decimal scale ({scale}) exceeds safety limit +/-{MAX_CQL_DECIMAL_SCALE}"
        )));
    }
    let unscaled = decode_cql_varint(&raw[4..])?;
    if scale == 0 {
        return Ok(unscaled);
    }
    let (neg, digits) = match unscaled.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, unscaled.as_str()),
    };
    if scale < 0 {
        let zeros = scale.unsigned_abs() as usize;
        let sign = if neg { "-" } else { "" };
        return Ok(format!("{sign}{digits}{}", "0".repeat(zeros)));
    }
    let scale_u = scale as usize;
    let sign = if neg { "-" } else { "" };
    if digits.len() <= scale_u {
        let pad = scale_u - digits.len();
        Ok(format!("{sign}0.{}{digits}", "0".repeat(pad)))
    } else {
        let split = digits.len() - scale_u;
        Ok(format!("{sign}{}.{}", &digits[..split], &digits[split..]))
    }
}

fn decode_signed_vint(bytes: &[u8], pos: &mut usize) -> CairnResult<i64> {
    let Some(&first) = bytes.get(*pos) else {
        return Err(CairnError::protocol("truncated CQL duration vint"));
    };
    *pos += 1;
    let extra = first.leading_ones() as usize;
    if extra > 8 {
        return Err(CairnError::protocol("invalid CQL vint prefix"));
    }
    let mut val = if extra == 8 {
        0u64
    } else {
        let mask = (1u8 << (7 - extra)) - 1;
        u64::from(first & mask)
    };
    for _ in 0..extra {
        let Some(&next) = bytes.get(*pos) else {
            return Err(CairnError::protocol("truncated CQL vint continuation"));
        };
        *pos += 1;
        val = (val << 8) | u64::from(next);
    }
    // ZigZag decode
    Ok(((val >> 1) as i64) ^ -((val & 1) as i64))
}

fn decode_cql_duration(raw: &[u8]) -> CairnResult<String> {
    let mut pos = 0usize;
    let months = decode_signed_vint(raw, &mut pos)?;
    let days = decode_signed_vint(raw, &mut pos)?;
    let nanos = decode_signed_vint(raw, &mut pos)?;
    Ok(format!("{months}mo{days}d{nanos}ns"))
}

fn encode_hex(raw: &[u8]) -> String {
    let mut out = String::with_capacity(2 + raw.len() * 2);
    out.push_str("0x");
    for &b in raw {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Decode a non-NULL CQL cell into an exact lossless UTF-8 representation.
pub fn decode_cql_cell_to_string(ty: &CqlType, raw: &[u8]) -> CairnResult<String> {
    match ty {
        CqlType::Ascii | CqlType::Text | CqlType::Varchar | CqlType::Custom(_) => {
            Ok(String::from_utf8_lossy(raw).into_owned())
        }
        CqlType::Boolean => {
            if raw.len() != 1 {
                return Err(CairnError::protocol("invalid CQL boolean byte length"));
            }
            Ok(if raw[0] != 0 { "true" } else { "false" }.to_string())
        }
        CqlType::Tinyint => {
            if raw.len() != 1 {
                return Err(CairnError::protocol("invalid CQL tinyint byte length"));
            }
            Ok((raw[0] as i8).to_string())
        }
        CqlType::Smallint => {
            if raw.len() != 2 {
                return Err(CairnError::protocol("invalid CQL smallint byte length"));
            }
            Ok(i16::from_be_bytes([raw[0], raw[1]]).to_string())
        }
        CqlType::Int => {
            if raw.len() != 4 {
                return Err(CairnError::protocol("invalid CQL int byte length"));
            }
            Ok(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_string())
        }
        CqlType::Bigint | CqlType::Counter => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL bigint byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(i64::from_be_bytes(b).to_string())
        }
        CqlType::Float => {
            if raw.len() != 4 {
                return Err(CairnError::protocol("invalid CQL float byte length"));
            }
            Ok(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_string())
        }
        CqlType::Double => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL double byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(f64::from_be_bytes(b).to_string())
        }
        CqlType::Varint => decode_cql_varint(raw),
        CqlType::Decimal => decode_cql_decimal(raw),
        CqlType::Uuid | CqlType::Timeuuid => {
            if raw.len() != 16 {
                return Err(CairnError::protocol("invalid CQL uuid byte length"));
            }
            let mut b = [0u8; 16];
            b.copy_from_slice(raw);
            Ok(Uuid::from_bytes(b).hyphenated().to_string())
        }
        CqlType::Inet => match raw.len() {
            4 => Ok(Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]).to_string()),
            16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(raw);
                Ok(Ipv6Addr::from(b).to_string())
            }
            _ => Err(CairnError::protocol("invalid CQL inet byte length")),
        },
        CqlType::Timestamp => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL timestamp byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            let ms = i64::from_be_bytes(b);
            let secs = ms.div_euclid(1_000);
            let rem_ms = ms.rem_euclid(1_000);
            let days = secs.div_euclid(86_400);
            let sod = secs.rem_euclid(86_400);
            let (y, m, d) = civil_from_unix_days(days);
            let hh = sod / 3600;
            let mm = (sod % 3600) / 60;
            let ss = sod % 60;
            if rem_ms == 0 {
                Ok(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z"))
            } else {
                Ok(format!(
                    "{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{rem_ms:03}Z"
                ))
            }
        }
        CqlType::Date => {
            if raw.len() != 4 {
                return Err(CairnError::protocol("invalid CQL date byte length"));
            }
            let centered = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let unix_days = i64::from(centered) - (1i64 << 31);
            let (y, m, d) = civil_from_unix_days(unix_days);
            Ok(format!("{y:04}-{m:02}-{d:02}"))
        }
        CqlType::Time => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL time byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            let ns = i64::from_be_bytes(b);
            let total_secs = ns.div_euclid(1_000_000_000);
            let rem_ns = ns.rem_euclid(1_000_000_000);
            let hh = total_secs / 3600;
            let mm = (total_secs % 3600) / 60;
            let ss = total_secs % 60;
            if rem_ns == 0 {
                Ok(format!("{hh:02}:{mm:02}:{ss:02}"))
            } else {
                let frac = format!("{rem_ns:09}");
                Ok(format!(
                    "{hh:02}:{mm:02}:{ss:02}.{}",
                    frac.trim_end_matches('0')
                ))
            }
        }
        CqlType::Duration => decode_cql_duration(raw),
        CqlType::Blob => Ok(encode_hex(raw)),
        CqlType::List(_)
        | CqlType::Set(_)
        | CqlType::Map(_, _)
        | CqlType::Udt { .. }
        | CqlType::Tuple(_) => Ok(cql_cell_to_json(ty, raw)?.to_string()),
    }
}

fn cql_cell_to_json(ty: &CqlType, raw: &[u8]) -> CairnResult<serde_json::Value> {
    match ty {
        CqlType::Boolean => Ok(serde_json::Value::Bool(
            raw.first().copied().unwrap_or(0) != 0,
        )),
        CqlType::Tinyint => {
            if raw.len() != 1 {
                return Err(CairnError::protocol("invalid CQL tinyint byte length"));
            }
            Ok(serde_json::Value::from(raw[0] as i8))
        }
        CqlType::Smallint => {
            if raw.len() != 2 {
                return Err(CairnError::protocol("invalid CQL smallint byte length"));
            }
            Ok(serde_json::Value::from(i16::from_be_bytes([
                raw[0], raw[1],
            ])))
        }
        CqlType::Int => {
            if raw.len() != 4 {
                return Err(CairnError::protocol("invalid CQL int byte length"));
            }
            Ok(serde_json::Value::from(i32::from_be_bytes([
                raw[0], raw[1], raw[2], raw[3],
            ])))
        }
        CqlType::Bigint | CqlType::Counter => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL bigint byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(serde_json::Value::from(i64::from_be_bytes(b)))
        }
        CqlType::Float => {
            if raw.len() != 4 {
                return Err(CairnError::protocol("invalid CQL float byte length"));
            }
            let v = f64::from(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]));
            Ok(serde_json::Number::from_f64(v)
                .map(serde_json::Value::Number)
                .unwrap_or_else(|| serde_json::Value::String(v.to_string())))
        }
        CqlType::Double => {
            if raw.len() != 8 {
                return Err(CairnError::protocol("invalid CQL double byte length"));
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            let v = f64::from_be_bytes(b);
            Ok(serde_json::Number::from_f64(v)
                .map(serde_json::Value::Number)
                .unwrap_or_else(|| serde_json::Value::String(v.to_string())))
        }
        CqlType::List(elem_ty) | CqlType::Set(elem_ty) => {
            let mut cur = CqlCursor::new(raw);
            let count = cur.read_i32()?;
            if count < 0 {
                return Err(CairnError::protocol("negative CQL collection length"));
            }
            let mut items = Vec::with_capacity((count as usize).min(1024));
            for _ in 0..count {
                match cur.read_bytes_opt()? {
                    Some(b) => items.push(cql_cell_to_json(elem_ty, &b)?),
                    None => items.push(serde_json::Value::Null),
                }
            }
            Ok(serde_json::Value::Array(items))
        }
        CqlType::Map(k_ty, v_ty) => {
            let mut cur = CqlCursor::new(raw);
            let count = cur.read_i32()?;
            if count < 0 {
                return Err(CairnError::protocol("negative CQL map length"));
            }
            let mut obj = serde_json::Map::new();
            for _ in 0..count {
                let k = match cur.read_bytes_opt()? {
                    Some(b) => decode_cql_cell_to_string(k_ty, &b)?,
                    None => "null".to_string(),
                };
                let v = match cur.read_bytes_opt()? {
                    Some(b) => cql_cell_to_json(v_ty, &b)?,
                    None => serde_json::Value::Null,
                };
                obj.insert(k, v);
            }
            Ok(serde_json::Value::Object(obj))
        }
        CqlType::Udt { fields, .. } => {
            let mut cur = CqlCursor::new(raw);
            let mut obj = serde_json::Map::new();
            for (fname, fty) in fields {
                if cur.pos >= raw.len() {
                    obj.insert(fname.clone(), serde_json::Value::Null);
                    continue;
                }
                let val = match cur.read_bytes_opt()? {
                    Some(b) => cql_cell_to_json(fty, &b)?,
                    None => serde_json::Value::Null,
                };
                obj.insert(fname.clone(), val);
            }
            Ok(serde_json::Value::Object(obj))
        }
        CqlType::Tuple(elems) => {
            let mut cur = CqlCursor::new(raw);
            let mut arr = Vec::with_capacity(elems.len());
            for ety in elems {
                if cur.pos >= raw.len() {
                    arr.push(serde_json::Value::Null);
                    continue;
                }
                let val = match cur.read_bytes_opt()? {
                    Some(b) => cql_cell_to_json(ety, &b)?,
                    None => serde_json::Value::Null,
                };
                arr.push(val);
            }
            Ok(serde_json::Value::Array(arr))
        }
        _ => Ok(serde_json::Value::String(decode_cql_cell_to_string(
            ty, raw,
        )?)),
    }
}

/// Decode a CQL `int`/`smallint`/`tinyint` cell directly into `i32`.
pub fn decode_cql_i32(ty: &CqlType, raw: &[u8]) -> CairnResult<i32> {
    match ty {
        CqlType::Tinyint if raw.len() == 1 => Ok(i32::from(raw[0] as i8)),
        CqlType::Smallint if raw.len() == 2 => Ok(i32::from(i16::from_be_bytes([raw[0], raw[1]]))),
        CqlType::Int if raw.len() == 4 => Ok(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])),
        _ => Err(CairnError::protocol(format!(
            "invalid CQL integer cell length {} for {}",
            raw.len(),
            ty.display_name()
        ))),
    }
}

/// Decode a CQL `bigint`/`counter` cell directly into `i64`.
pub fn decode_cql_i64(raw: &[u8]) -> CairnResult<i64> {
    if raw.len() != 8 {
        return Err(CairnError::protocol("invalid CQL bigint byte length"));
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(raw);
    Ok(i64::from_be_bytes(b))
}

/// Decode a CQL `float`/`double` cell directly into `f64`.
pub fn decode_cql_f64(ty: &CqlType, raw: &[u8]) -> CairnResult<f64> {
    match ty {
        CqlType::Float if raw.len() == 4 => Ok(f64::from(f32::from_be_bytes([
            raw[0], raw[1], raw[2], raw[3],
        ]))),
        CqlType::Double if raw.len() == 8 => {
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(f64::from_be_bytes(b))
        }
        _ => Err(CairnError::protocol(format!(
            "invalid CQL float cell length {} for {}",
            raw.len(),
            ty.display_name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_zero_col_rows_body(rows_count: i32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0x0002i32.to_be_bytes()); // RESULT kind = Rows
        body.extend_from_slice(&0i32.to_be_bytes()); // flags = 0
        body.extend_from_slice(&0i32.to_be_bytes()); // col_count = 0
        body.extend_from_slice(&rows_count.to_be_bytes()); // rows_count
        body
    }

    #[test]
    fn zero_column_rows_frame_rejects_nonzero_and_huge_row_counts_without_oom() {
        // H7 reproducers: col_count == 0 with huge rows_count MUST fail fast
        for malicious_rows in [i32::MAX, 100_000_000, 1, -1] {
            let body = build_zero_col_rows_body(malicious_rows);
            let err = decode_result_body(&body).unwrap_err();
            assert!(
                matches!(err, CairnError::Protocol(_)),
                "expected Protocol error for col_count=0, rows_count={malicious_rows}, got: {err}"
            );
        }

        // Valid empty result set (0 columns, 0 rows) still succeeds
        let empty = build_zero_col_rows_body(0);
        let parsed = decode_result_body(&empty).unwrap();
        match parsed {
            CqlResult::Rows(page) => {
                assert!(page.columns.is_empty());
                assert!(page.rows.is_empty());
            }
            other => panic!("expected empty Rows page, got: {other:?}"),
        }
    }
}
