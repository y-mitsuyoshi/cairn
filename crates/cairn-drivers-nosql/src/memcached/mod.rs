//! Pure-Rust Memcached ASCII protocol driver (`KeyValueDriver`) over TCP or `tokio-rustls` TLS.
//!
//! Safety & protocol guarantees:
//! - Strict key validation rejects `\r`, `\n`, `\0`, whitespace, control bytes (`<= 0x20`, `0x7f`),
//!   and keys longer than 250 bytes to prevent Memcached ASCII command smuggling.
//! - Enforces Read-Only mode via both `DefaultSafetyPolicy` and an explicit driver-level allowlist
//!   (`VERSION`, `GET`, `GETS`, read-only `STATS`, `LRU_CRAWLER METADUMP`).
//! - Cursor-paginated key discovery uses `lru_crawler metadump all` with automatic fallback to
//!   `stats items` + `stats cachedump <slab> 0` on older Memcached deployments.
//! - Supports bounded connect/IO timeouts, SSH loopback tunneling with preserved remote TLS SNI,
//!   and deterministic connection teardown/reconnect on cancellation or framing errors.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine as _;
use cairn_core::tls::{
    build_rustls_config, ensure_rustls_ring_provider, parse_server_name, TlsConfig,
};
use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, DataSourceDriver, DefaultSafetyPolicy, EngineId,
    ExecutionContext, ExecutionIntent, HealthStatus, KeyValueDriver, KvCommandOutcome,
    KvKeySummary, KvScanPage, KvTopology, KvValueEntry, KvValueType, Paradigm, PolicyDecision,
    PreExecutionPolicy, Redactor, ServerMetricItem, ServerMetricsSnapshot,
};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::KeyValue];

/// Default Memcached port.
pub const DEFAULT_MEMCACHED_PORT: u16 = 11211;

/// Default connection establishment timeout (15 seconds).
pub const DEFAULT_MEMCACHED_CONNECT_TIMEOUT_MS: u64 = 15_000;

/// Default socket read/write timeout (15 seconds).
pub const DEFAULT_MEMCACHED_IO_TIMEOUT_MS: u64 = 15_000;

/// Memcached ASCII protocol maximum key length (bytes).
pub const MAX_MEMCACHED_KEY_BYTES: usize = 250;

/// Hard upper bound on `scan_keys` page size.
pub const MAX_MEMCACHED_SCAN_COUNT: u32 = 1_000;

/// Upper bound on single ASCII response header line length (64 KiB).
const MAX_LINE_BYTES: usize = 64 * 1024;

/// Upper bound on single value payload size (16 MiB).
const MAX_VALUE_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound on total keys collected from `lru_crawler metadump` / `cachedump` to cap RAM.
const MAX_DISCOVERED_KEYS: usize = 50_000;

/// Upper bound on slab classes enumerated during `stats cachedump` fallback.
const MAX_CACHEDUMP_SLABS: usize = 64;

/// Maximum `stats items` lines retained for slab discovery (the rest are drained, not stored).
const MAX_STATS_ITEMS_LINES: usize = 4_096;

/// Hard cap on lines drained from any multi-line `stats` style response before the socket is
/// dropped as hostile/desynchronized.
const MAX_STATS_DRAIN_LINES: usize = 65_536;

/// Maximum number of keys accepted in a single interactive `GET`/`GETS` command.
const MAX_MULTI_GET_KEYS: usize = 100;

/// Maximum cumulative value bytes accepted in a single interactive `GET`/`GETS` response.
const MAX_MULTI_GET_TOTAL_BYTES: usize = 32 * 1024 * 1024;

/// Maximum characters of each value rendered in interactive `GET`/`GETS` CLI output.
const MAX_CLI_VALUE_PREVIEW_CHARS: usize = 4_096;

/// Memcached relative expiration ceiling (30 days in seconds); larger TTLs must be Unix timestamps.
const MEMCACHED_MAX_RELATIVE_TTL_SECS: i64 = 60 * 60 * 24 * 30;

/// Connection configuration for Memcached.
///
/// Implements a custom redacted `Debug` delegating to `TlsConfig`'s redacted `Debug`.
#[derive(Clone)]
pub struct MemcachedConnectOptions {
    pub host: String,
    pub port: u16,
    /// Optional local loopback address (`127.0.0.1:<port>`) when routing through an SSH tunnel.
    /// TLS SNI & certificate hostname verification always use `self.host`.
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub read_only: bool,
    pub connect_timeout_ms: Option<u64>,
    pub io_timeout_ms: Option<u64>,
}

impl fmt::Debug for MemcachedConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemcachedConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tunnel_local_addr", &self.tunnel_local_addr)
            .field("tls", &self.tls)
            .field("read_only", &self.read_only)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("io_timeout_ms", &self.io_timeout_ms)
            .finish()
    }
}

/// Validate a Memcached key against ASCII protocol command smuggling (`\r`, `\n`, `\0`,
/// whitespace, control bytes `<= 0x20` or `0x7f`) and the 250-byte key limit.
pub fn validate_memcached_key(key: &str) -> CairnResult<()> {
    if key.is_empty() {
        return Err(CairnError::invalid_input("Memcached key cannot be empty"));
    }
    if key.len() > MAX_MEMCACHED_KEY_BYTES {
        return Err(CairnError::invalid_input(format!(
            "Memcached key exceeds maximum length of {MAX_MEMCACHED_KEY_BYTES} bytes"
        )));
    }
    for byte in key.bytes() {
        if byte <= 0x20 || byte == 0x7f {
            return Err(CairnError::invalid_input(
                "Memcached key must not contain whitespace, CR, LF, NUL, or control characters",
            ));
        }
    }
    Ok(())
}

/// Validate an ASCII protocol command token (verb, subcommand, numeric arg) against
/// CR/LF/NUL/whitespace/control-byte command smuggling.
pub fn validate_memcached_token(token: &str) -> CairnResult<()> {
    if token.is_empty() {
        return Err(CairnError::invalid_input(
            "Memcached command token cannot be empty",
        ));
    }
    for byte in token.bytes() {
        if byte <= 0x20 || byte == 0x7f {
            return Err(CairnError::invalid_input(
                "Memcached command token contains illegal whitespace or control bytes",
            ));
        }
    }
    Ok(())
}

/// Returns `true` strictly for Memcached commands that are guaranteed read-only.
pub fn is_memcached_read_only_command(command: &[String]) -> bool {
    let Some(verb_raw) = command.first() else {
        return false;
    };
    let verb = verb_raw.trim().to_ascii_uppercase();
    match verb.as_str() {
        "VERSION" => command.len() == 1,
        "GET" | "GETS" => command.len() >= 2,
        "STATS" => match command.get(1).map(|s| s.trim().to_ascii_uppercase()) {
            None => true,
            Some(sub) => matches!(
                sub.as_str(),
                "ITEMS" | "SLABS" | "SIZES" | "SETTINGS" | "CACHEDUMP" | "CONNS"
            ),
        },
        "LRU_CRAWLER" => command
            .get(1)
            .is_some_and(|sub| sub.trim().eq_ignore_ascii_case("METADUMP")),
        _ => false,
    }
}

/// Convert a positive relative TTL into the Memcached ASCII `exptime` field:
/// `None` -> `0` (persistent), `1..=30 days` -> relative seconds, `> 30 days` -> Unix timestamp.
pub fn encode_memcached_exptime(ttl_seconds: Option<i64>, now_unix_secs: i64) -> CairnResult<u64> {
    match ttl_seconds {
        None => Ok(0),
        Some(secs) if secs <= 0 => Err(CairnError::invalid_input(
            "TTL must be a positive number of seconds (pass null/None to clear TTL)",
        )),
        Some(secs) if secs <= MEMCACHED_MAX_RELATIVE_TTL_SECS => {
            u64::try_from(secs).map_err(|_| CairnError::invalid_input("invalid TTL value"))
        }
        Some(secs) => {
            let abs = now_unix_secs.saturating_add(secs);
            u64::try_from(abs).map_err(|_| CairnError::invalid_input("TTL timestamp overflow"))
        }
    }
}

/// Percent-decode a Memcached `lru_crawler metadump` key value (`%XX` -> byte).
pub fn percent_decode_memcached_key(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse one line from `lru_crawler metadump all`:
/// `key=<url_encoded> exp=<unix_ts_or_-1> la=<ts> cas=<u64> fetch=<yes|no> cls=<u32> size=<u32>`
pub fn parse_metadump_line(line: &str, now_unix_secs: i64) -> Option<KvKeySummary> {
    let mut key: Option<String> = None;
    let mut exp: Option<i64> = None;
    for part in line.split_whitespace() {
        if let Some(raw_key) = part.strip_prefix("key=") {
            key = Some(percent_decode_memcached_key(raw_key));
        } else if let Some(raw_exp) = part.strip_prefix("exp=") {
            exp = raw_exp.parse::<i64>().ok();
        }
    }
    let decoded_key = key.filter(|k| !k.is_empty())?;
    let ttl_seconds = exp.and_then(|ts| {
        if ts <= 0 {
            None
        } else {
            Some((ts - now_unix_secs).max(0))
        }
    });
    Some(KvKeySummary {
        key: decoded_key,
        value_type: Some(KvValueType::String),
        ttl_seconds,
    })
}

/// Extract active slab class IDs from `stats items` output (`STAT items:<slab_id>:number <n>`).
pub fn parse_stats_items_slab_ids(lines: &[String]) -> Vec<u32> {
    let mut non_empty = BTreeSet::new();
    let mut all_seen = BTreeSet::new();
    for line in lines {
        let Some(rest) = line.strip_prefix("STAT items:") else {
            continue;
        };
        let mut split = rest.split_whitespace();
        let Some(metric) = split.next() else {
            continue;
        };
        let val = split.next().and_then(|v| v.parse::<u64>().ok());
        let Some((slab_str, field)) = metric.split_once(':') else {
            continue;
        };
        let Ok(slab_id) = slab_str.parse::<u32>() else {
            continue;
        };
        all_seen.insert(slab_id);
        if field == "number" && val.unwrap_or(0) > 0 {
            non_empty.insert(slab_id);
        }
    }
    let chosen = if non_empty.is_empty() {
        all_seen
    } else {
        non_empty
    };
    chosen.into_iter().take(MAX_CACHEDUMP_SLABS).collect()
}

/// Parse one line from `stats cachedump <slab> 0`:
/// `ITEM <key> [<bytes> b; <exp_unix_ts> s]`
pub fn parse_cachedump_line(line: &str, now_unix_secs: i64) -> Option<KvKeySummary> {
    let rest = line.strip_prefix("ITEM ")?;
    let (key_part, meta_part) = rest.rsplit_once(" [")?;
    let key = key_part.trim();
    if key.is_empty() {
        return None;
    }
    let exp_secs = meta_part
        .split_once(';')
        .map(|(_, right)| right.trim())
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
        .and_then(|s| s.strip_suffix('s'))
        .map(str::trim)
        .and_then(|s| s.parse::<i64>().ok());

    let ttl_seconds = exp_secs.and_then(|ts| {
        if ts <= 0 {
            None
        } else {
            Some((ts - now_unix_secs).max(0))
        }
    });

    Some(KvKeySummary {
        key: key.to_string(),
        value_type: Some(KvValueType::String),
        ttl_seconds,
    })
}

/// Linear-time glob matcher supporting `*` (0+ chars) and `?` (1 char), safe against ReDoS.
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Parse `stats` response lines (`STAT <name> <value>`) into a sorted map.
pub fn parse_memcached_stats(lines: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in lines {
        let Some(rest) = line.strip_prefix("STAT ") else {
            continue;
        };
        if let Some((k, v)) = rest.split_once(' ') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

/// Build a structured `ServerMetricsSnapshot` from parsed Memcached `stats`.
pub fn build_memcached_metrics_snapshot(stats: &BTreeMap<String, String>) -> ServerMetricsSnapshot {
    let mut metrics = Vec::new();
    let get_u64 = |k: &str| stats.get(k).and_then(|v| v.parse::<u64>().ok());

    let version = stats
        .get("version")
        .cloned()
        .unwrap_or_else(|| "unknown".to_string());
    let curr_items = get_u64("curr_items").unwrap_or(0);
    let curr_conns = get_u64("curr_connections").unwrap_or(0);
    let bytes_used = get_u64("bytes").unwrap_or(0);
    let limit_maxbytes = get_u64("limit_maxbytes").unwrap_or(0);
    let get_hits = get_u64("get_hits").unwrap_or(0);
    let get_misses = get_u64("get_misses").unwrap_or(0);
    let evictions = get_u64("evictions").unwrap_or(0);

    metrics.push(ServerMetricItem {
        key: "version".to_string(),
        label: "Server Version".to_string(),
        value: version.clone(),
        unit: None,
        category: "Server".to_string(),
    });

    if let Some(uptime) = get_u64("uptime") {
        metrics.push(ServerMetricItem {
            key: "uptime".to_string(),
            label: "Uptime".to_string(),
            value: uptime.to_string(),
            unit: Some("s".to_string()),
            category: "Server".to_string(),
        });
    }

    metrics.push(ServerMetricItem {
        key: "curr_connections".to_string(),
        label: "Current Connections".to_string(),
        value: curr_conns.to_string(),
        unit: None,
        category: "Connections".to_string(),
    });

    metrics.push(ServerMetricItem {
        key: "curr_items".to_string(),
        label: "Current Items".to_string(),
        value: curr_items.to_string(),
        unit: None,
        category: "Cache".to_string(),
    });

    if let Some(total_items) = get_u64("total_items") {
        metrics.push(ServerMetricItem {
            key: "total_items".to_string(),
            label: "Total Items Stored".to_string(),
            value: total_items.to_string(),
            unit: None,
            category: "Cache".to_string(),
        });
    }

    metrics.push(ServerMetricItem {
        key: "bytes".to_string(),
        label: "Memory Used".to_string(),
        value: bytes_used.to_string(),
        unit: Some("bytes".to_string()),
        category: "Memory".to_string(),
    });

    metrics.push(ServerMetricItem {
        key: "limit_maxbytes".to_string(),
        label: "Memory Limit".to_string(),
        value: limit_maxbytes.to_string(),
        unit: Some("bytes".to_string()),
        category: "Memory".to_string(),
    });

    if limit_maxbytes > 0 {
        let pct = (bytes_used as f64) * 100.0 / (limit_maxbytes as f64);
        metrics.push(ServerMetricItem {
            key: "memory_utilization_pct".to_string(),
            label: "Memory Utilization".to_string(),
            value: format!("{pct:.2}"),
            unit: Some("%".to_string()),
            category: "Memory".to_string(),
        });
    }

    metrics.push(ServerMetricItem {
        key: "get_hits".to_string(),
        label: "GET Hits".to_string(),
        value: get_hits.to_string(),
        unit: None,
        category: "Cache".to_string(),
    });

    metrics.push(ServerMetricItem {
        key: "get_misses".to_string(),
        label: "GET Misses".to_string(),
        value: get_misses.to_string(),
        unit: None,
        category: "Cache".to_string(),
    });

    let total_gets = get_hits.saturating_add(get_misses);
    let hit_ratio_str = if total_gets > 0 {
        format!("{:.2}", (get_hits as f64) * 100.0 / (total_gets as f64))
    } else {
        "0.00".to_string()
    };
    metrics.push(ServerMetricItem {
        key: "cache_hit_ratio".to_string(),
        label: "Cache Hit Ratio".to_string(),
        value: hit_ratio_str.clone(),
        unit: Some("%".to_string()),
        category: "Cache".to_string(),
    });

    metrics.push(ServerMetricItem {
        key: "evictions".to_string(),
        label: "Evictions".to_string(),
        value: evictions.to_string(),
        unit: None,
        category: "Cache".to_string(),
    });

    if let Some(cmd_get) = get_u64("cmd_get") {
        metrics.push(ServerMetricItem {
            key: "cmd_get".to_string(),
            label: "Total GET Commands".to_string(),
            value: cmd_get.to_string(),
            unit: None,
            category: "Throughput".to_string(),
        });
    }

    if let Some(cmd_set) = get_u64("cmd_set") {
        metrics.push(ServerMetricItem {
            key: "cmd_set".to_string(),
            label: "Total SET Commands".to_string(),
            value: cmd_set.to_string(),
            unit: None,
            category: "Throughput".to_string(),
        });
    }

    let summary = format!(
        "Memcached {version} • {curr_items} items • {hit_ratio_str}% hit ratio • {evictions} evictions • {curr_conns} conns"
    );

    ServerMetricsSnapshot {
        engine: EngineId::Memcached,
        summary,
        metrics,
        collected_at_ms: now_epoch_ms(),
    }
}

enum MemcachedStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for MemcachedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MemcachedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

struct MemcachedConn {
    reader: BufReader<MemcachedStream>,
    /// Set by an operation that stopped reading a multi-line response early (or otherwise left
    /// unread bytes on the wire). `with_conn` drops a poisoned socket while still holding the
    /// pool lock so no concurrent operation can ever observe a desynchronized stream.
    poisoned: bool,
}

impl MemcachedConn {
    fn new(stream: MemcachedStream) -> Self {
        Self {
            reader: BufReader::new(stream),
            poisoned: false,
        }
    }

    fn poison(&mut self) {
        self.poisoned = true;
    }

    async fn write_all_flush(&mut self, data: &[u8]) -> CairnResult<()> {
        let inner = self.reader.get_mut();
        inner.write_all(data).await.map_err(map_io_error)?;
        inner.flush().await.map_err(map_io_error)?;
        Ok(())
    }

    async fn read_line_bounded(&mut self) -> CairnResult<String> {
        let mut out = Vec::with_capacity(128);
        loop {
            let available = self.reader.fill_buf().await.map_err(map_io_error)?;
            if available.is_empty() {
                if out.is_empty() {
                    return Err(CairnError::network(
                        "Memcached connection closed unexpectedly",
                    ));
                }
                break;
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if out.len().saturating_add(take) > MAX_LINE_BYTES {
                    return Err(CairnError::protocol(format!(
                        "Memcached response line exceeded {MAX_LINE_BYTES} bytes"
                    )));
                }
                out.extend_from_slice(&available[..take]);
                self.reader.consume(take);
                break;
            }
            let avail_len = available.len();
            if out.len().saturating_add(avail_len) > MAX_LINE_BYTES {
                return Err(CairnError::protocol(format!(
                    "Memcached response line exceeded {MAX_LINE_BYTES} bytes"
                )));
            }
            out.extend_from_slice(available);
            self.reader.consume(avail_len);
        }
        while matches!(out.last(), Some(b'\n' | b'\r')) {
            out.pop();
        }
        String::from_utf8(out)
            .map_err(|_| CairnError::protocol("Memcached returned non-UTF-8 protocol header line"))
    }

    async fn read_value_block(&mut self, expected_bytes: usize) -> CairnResult<Vec<u8>> {
        if expected_bytes > MAX_VALUE_BYTES {
            return Err(CairnError::protocol(format!(
                "Memcached value length {expected_bytes} exceeds safety cap of {MAX_VALUE_BYTES} bytes"
            )));
        }
        let mut buf = vec![0u8; expected_bytes];
        self.reader
            .read_exact(&mut buf)
            .await
            .map_err(map_io_error)?;
        let mut crlf = [0u8; 2];
        self.reader
            .read_exact(&mut crlf)
            .await
            .map_err(map_io_error)?;
        if crlf != *b"\r\n" {
            return Err(CairnError::protocol(
                "Memcached value block missing terminating CRLF",
            ));
        }
        Ok(buf)
    }
}

/// Pure-Rust async Memcached driver implementing `DataSourceDriver` and `KeyValueDriver`.
pub struct MemcachedDriver {
    opts: MemcachedConnectOptions,
    connect_timeout: Duration,
    io_timeout: Duration,
    conn: Mutex<Option<MemcachedConn>>,
    disconnected: AtomicBool,
    policy: DefaultSafetyPolicy,
}

impl MemcachedDriver {
    /// Connect to a Memcached server, verify protocol responsiveness via `version`, and return the driver.
    pub async fn connect(opts: MemcachedConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let trimmed_host = opts.host.trim();
        if trimmed_host.is_empty() {
            return Err(CairnError::invalid_input("Memcached host cannot be empty"));
        }
        if opts.port == 0 {
            return Err(CairnError::invalid_input("Memcached port cannot be 0"));
        }

        let connect_timeout = Duration::from_millis(
            opts.connect_timeout_ms
                .filter(|&ms| ms > 0)
                .unwrap_or(DEFAULT_MEMCACHED_CONNECT_TIMEOUT_MS),
        );
        let io_timeout = Duration::from_millis(
            opts.io_timeout_ms
                .filter(|&ms| ms > 0)
                .unwrap_or(DEFAULT_MEMCACHED_IO_TIMEOUT_MS),
        );

        let mut initial_conn = open_memcached_connection(&opts, connect_timeout).await?;
        // Verify server speaks Memcached ASCII protocol upfront.
        tokio::time::timeout(io_timeout, async {
            initial_conn.write_all_flush(b"version\r\n").await?;
            let line = initial_conn.read_line_bounded().await?;
            if !line.starts_with("VERSION ") {
                return Err(CairnError::protocol(format!(
                    "unexpected Memcached version banner: {}",
                    Redactor::redact(&line)
                )));
            }
            Ok::<(), CairnError>(())
        })
        .await
        .map_err(|_| {
            CairnError::timeout(format!(
                "Memcached handshake timed out after {} ms",
                io_timeout.as_millis()
            ))
        })??;

        Ok(Self {
            opts,
            connect_timeout,
            io_timeout,
            conn: Mutex::new(Some(initial_conn)),
            disconnected: AtomicBool::new(false),
            policy: DefaultSafetyPolicy::new(),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.opts.read_only
    }

    /// Execute an async protocol operation against the pooled connection with cancellation
    /// and I/O timeout enforcement. Drops the socket on any error/cancel so framing stays clean.
    async fn with_conn<T, F>(&self, ctx: &ExecutionContext, op: F) -> CairnResult<T>
    where
        F: for<'a> FnOnce(
            &'a mut MemcachedConn,
        )
            -> Pin<Box<dyn std::future::Future<Output = CairnResult<T>> + Send + 'a>>,
    {
        if self.disconnected.load(Ordering::SeqCst) {
            return Err(CairnError::network("Memcached driver is disconnected"));
        }
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let mut guard = self.conn.lock().await;
        if guard.is_none() {
            let fresh = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(CairnError::Cancelled),
                res = open_memcached_connection(&self.opts, self.connect_timeout) => res?,
            };
            *guard = Some(fresh);
        }

        let Some(conn) = guard.as_mut() else {
            return Err(CairnError::internal("memcached connection slot empty"));
        };

        let result = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(CairnError::Cancelled),
            timed = tokio::time::timeout(self.io_timeout, op(conn)) => {
                match timed {
                    Ok(inner) => inner,
                    Err(_) => Err(CairnError::timeout(format!(
                        "Memcached operation timed out after {} ms",
                        self.io_timeout.as_millis()
                    ))),
                }
            }
        };

        if result.is_err() || guard.as_ref().is_some_and(|c| c.poisoned) {
            // Drop socket (while STILL holding the pool lock) so a timed-out, cancelled,
            // early-terminated, or desynchronized stream is never reused by another operation.
            *guard = None;
        }
        result
    }

    async fn discover_all_keys(&self, ctx: &ExecutionContext) -> CairnResult<Vec<KvKeySummary>> {
        let now_secs = current_unix_secs();

        // Strategy 1: `lru_crawler metadump all` (Memcached >= 1.5.12)
        let metadump_keys: Option<Vec<KvKeySummary>> = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(b"lru_crawler metadump all\r\n")
                        .await?;
                    let mut keys = Vec::new();
                    loop {
                        let line = conn.read_line_bounded().await?;
                        if line == "END" {
                            return Ok(Some(keys));
                        }
                        if line == "ERROR"
                            || line.starts_with("CLIENT_ERROR")
                            || line.starts_with("SERVER_ERROR")
                            || line.starts_with("BUSY")
                        {
                            // Single-line rejection: stream stays in sync, fall back below.
                            return Ok(None);
                        }
                        if let Some(summary) = parse_metadump_line(&line, now_secs) {
                            keys.push(summary);
                            if keys.len() >= MAX_DISCOVERED_KEYS {
                                // Remaining metadump lines are unread: drop the socket.
                                conn.poison();
                                return Ok(Some(keys));
                            }
                        }
                    }
                })
            })
            .await?;

        if let Some(keys) = metadump_keys {
            return Ok(dedup_and_sort_keys(keys));
        }

        // Strategy 2 fallback: `stats items` -> `stats cachedump <slab> 0`
        let fallback_keys = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(b"stats items\r\n").await?;
                    let mut item_lines = Vec::new();
                    let mut total_lines = 0usize;
                    loop {
                        let line = conn.read_line_bounded().await?;
                        if line == "END" {
                            break;
                        }
                        if line == "ERROR" || line.starts_with("SERVER_ERROR") {
                            return Err(CairnError::protocol(format!(
                                "Memcached stats items failed: {}",
                                Redactor::redact(&line)
                            )));
                        }
                        total_lines += 1;
                        if total_lines > MAX_STATS_DRAIN_LINES {
                            conn.poison();
                            return Err(CairnError::protocol(format!(
                                "Memcached stats items exceeded {MAX_STATS_DRAIN_LINES} lines"
                            )));
                        }
                        // Always drain to `END` so the stream stays in sync for `cachedump`.
                        if item_lines.len() < MAX_STATS_ITEMS_LINES {
                            item_lines.push(line);
                        }
                    }

                    let slabs = parse_stats_items_slab_ids(&item_lines);
                    let mut keys = Vec::new();
                    'slabs: for slab_id in slabs {
                        let cmd = format!("stats cachedump {slab_id} 0\r\n");
                        conn.write_all_flush(cmd.as_bytes()).await?;
                        loop {
                            let line = conn.read_line_bounded().await?;
                            if line == "END" {
                                break;
                            }
                            if line == "ERROR"
                                || line.starts_with("CLIENT_ERROR")
                                || line.starts_with("SERVER_ERROR")
                            {
                                break;
                            }
                            if let Some(summary) = parse_cachedump_line(&line, now_secs) {
                                keys.push(summary);
                                if keys.len() >= MAX_DISCOVERED_KEYS {
                                    // Remaining cachedump lines are unread: drop the socket.
                                    conn.poison();
                                    break 'slabs;
                                }
                            }
                        }
                    }
                    Ok(keys)
                })
            })
            .await?;

        Ok(dedup_and_sort_keys(fallback_keys))
    }

    async fn execute_raw_storage_cmd(
        &self,
        ctx: &ExecutionContext,
        verb: &str,
        key: &str,
        flags: u32,
        exptime: u64,
        payload: &[u8],
    ) -> CairnResult<String> {
        validate_memcached_key(key)?;
        if payload.len() > MAX_VALUE_BYTES {
            return Err(CairnError::invalid_input(format!(
                "Memcached value exceeds {MAX_VALUE_BYTES} bytes"
            )));
        }
        let header = format!(
            "{} {key} {flags} {exptime} {}\r\n",
            verb.to_ascii_lowercase(),
            payload.len()
        );
        let mut wire = Vec::with_capacity(header.len() + payload.len() + 2);
        wire.extend_from_slice(header.as_bytes());
        wire.extend_from_slice(payload);
        wire.extend_from_slice(b"\r\n");

        self.with_conn(ctx, |conn| {
            Box::pin(async move {
                conn.write_all_flush(&wire).await?;
                let reply = conn.read_line_bounded().await?;
                if reply.starts_with("CLIENT_ERROR") || reply.starts_with("SERVER_ERROR") {
                    return Err(CairnError::protocol(Redactor::redact(&reply)));
                }
                Ok(reply)
            })
        })
        .await
    }
}

fn dedup_and_sort_keys(keys: Vec<KvKeySummary>) -> Vec<KvKeySummary> {
    let mut map: BTreeMap<String, KvKeySummary> = BTreeMap::new();
    for item in keys {
        map.entry(item.key.clone()).or_insert(item);
    }
    map.into_values().collect()
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

async fn open_memcached_connection(
    opts: &MemcachedConnectOptions,
    connect_timeout: Duration,
) -> CairnResult<MemcachedConn> {
    let tcp = if let Some(local) = opts.tunnel_local_addr {
        tokio::time::timeout(connect_timeout, TcpStream::connect(local))
            .await
            .map_err(|_| {
                CairnError::timeout(format!(
                    "Memcached TCP connect timed out after {} ms",
                    connect_timeout.as_millis()
                ))
            })?
            .map_err(map_io_error)?
    } else {
        let tcp_target = format_host_port(&opts.host, opts.port);
        tokio::time::timeout(connect_timeout, TcpStream::connect(&tcp_target))
            .await
            .map_err(|_| {
                CairnError::timeout(format!(
                    "Memcached TCP connect timed out after {} ms",
                    connect_timeout.as_millis()
                ))
            })?
            .map_err(map_io_error)?
    };
    let _ = tcp.set_nodelay(true);

    if opts.tls.enabled {
        let rustls_cfg = build_rustls_config(&opts.tls)?;
        let connector = TlsConnector::from(Arc::new(rustls_cfg));
        let server_name = parse_server_name(&opts.host)?;
        let tls_stream = tokio::time::timeout(connect_timeout, connector.connect(server_name, tcp))
            .await
            .map_err(|_| {
                CairnError::timeout(format!(
                    "Memcached TLS handshake timed out after {} ms",
                    connect_timeout.as_millis()
                ))
            })?
            .map_err(|e| CairnError::tls(format!("Memcached TLS handshake failed: {e}")))?;
        Ok(MemcachedConn::new(MemcachedStream::Tls(Box::new(
            tls_stream,
        ))))
    } else {
        Ok(MemcachedConn::new(MemcachedStream::Plain(tcp)))
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

fn map_io_error(err: std::io::Error) -> CairnError {
    if err.kind() == std::io::ErrorKind::TimedOut {
        CairnError::timeout(format!("Memcached socket timeout: {err}"))
    } else {
        CairnError::network(format!("Memcached I/O error: {err}"))
    }
}

fn parse_value_header(line: &str) -> CairnResult<(String, u32, usize, Option<u64>)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 4 || parts[0] != "VALUE" {
        return Err(CairnError::protocol(format!(
            "malformed Memcached VALUE header: {}",
            Redactor::redact(line)
        )));
    }
    let key = parts[1].to_string();
    let flags = parts[2]
        .parse::<u32>()
        .map_err(|_| CairnError::protocol("invalid flags in Memcached VALUE header"))?;
    let bytes = parts[3]
        .parse::<usize>()
        .map_err(|_| CairnError::protocol("invalid byte length in Memcached VALUE header"))?;
    let cas = parts.get(4).and_then(|s| s.parse::<u64>().ok());
    Ok((key, flags, bytes, cas))
}

#[async_trait]
impl DataSourceDriver for MemcachedDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Memcached
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let banner = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(b"version\r\n").await?;
                    conn.read_line_bounded().await
                })
            })
            .await?;

        let version = banner
            .strip_prefix("VERSION ")
            .map(str::trim)
            .map(str::to_string);
        Ok(HealthStatus {
            ok: version.is_some(),
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: version.map(|v| format!("Memcached {v}")),
            detail: Some(if self.opts.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        self.disconnected.store(true, Ordering::SeqCst);
        let mut guard = self.conn.lock().await;
        if let Some(mut conn) = guard.take() {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                conn.write_all_flush(b"quit\r\n"),
            )
            .await;
        }
        Ok(())
    }

    fn key_value(&self) -> Option<&dyn KeyValueDriver> {
        Some(self)
    }
}

#[async_trait]
impl KeyValueDriver for MemcachedDriver {
    async fn topology_info(&self, ctx: &ExecutionContext) -> CairnResult<KvTopology> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        Ok(KvTopology::Standalone)
    }

    async fn scan_keys(
        &self,
        ctx: &ExecutionContext,
        cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage> {
        let clamped_count = count.clamp(1, MAX_MEMCACHED_SCAN_COUNT) as usize;
        let all_keys = self.discover_all_keys(ctx).await?;
        let trimmed_pattern = pattern
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "*");

        let filtered: Vec<KvKeySummary> = match trimmed_pattern {
            None => all_keys,
            Some(pat) => all_keys
                .into_iter()
                .filter(|item| glob_matches(pat, &item.key))
                .collect(),
        };

        let offset = usize::try_from(cursor).unwrap_or(usize::MAX);
        if offset >= filtered.len() {
            return Ok(KvScanPage {
                next_cursor: 0,
                next_cursor_token: None,
                keys: Vec::new(),
            });
        }

        let end = offset.saturating_add(clamped_count).min(filtered.len());
        let page_keys = filtered[offset..end].to_vec();
        let (next_cursor, next_cursor_token) = if end < filtered.len() {
            let next = end as u64;
            (next, Some(next.to_string()))
        } else {
            (0, None)
        };

        Ok(KvScanPage {
            next_cursor,
            next_cursor_token,
            keys: page_keys,
        })
    }

    async fn get_value(&self, ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry> {
        validate_memcached_key(key)?;
        let req = format!("gets {key}\r\n");
        let found: Option<(u32, Option<u64>, Vec<u8>)> = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(req.as_bytes()).await?;
                    let mut result = None;
                    loop {
                        let line = conn.read_line_bounded().await?;
                        if line == "END" {
                            return Ok(result);
                        }
                        if line == "ERROR"
                            || line.starts_with("CLIENT_ERROR")
                            || line.starts_with("SERVER_ERROR")
                        {
                            return Err(CairnError::protocol(Redactor::redact(&line)));
                        }
                        if line.starts_with("VALUE ") {
                            let (_ret_key, flags, byte_len, cas) = parse_value_header(&line)?;
                            let raw = conn.read_value_block(byte_len).await?;
                            result = Some((flags, cas, raw));
                        }
                    }
                })
            })
            .await?;

        let Some((flags, cas, raw_bytes)) = found else {
            return Err(CairnError::not_found(format!(
                "Memcached key `{key}` not found"
            )));
        };

        let byte_len = raw_bytes.len() as u64;
        let payload_json = match String::from_utf8(raw_bytes) {
            Ok(text) => serde_json::to_string(&text)?,
            Err(err) => {
                let bytes = err.into_bytes();
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                serde_json::json!({
                    "encoding": "base64",
                    "flags": flags,
                    "cas": cas,
                    "bytes": bytes.len(),
                    "base64": b64,
                })
                .to_string()
            }
        };

        Ok(KvValueEntry {
            key: key.to_string(),
            value_type: KvValueType::String,
            ttl_seconds: None,
            payload_json,
            total_count: Some(byte_len),
            truncated: false,
        })
    }

    async fn set_value(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        _value_type: KvValueType,
        value_json: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<()> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Memcached set_value is blocked in read-only mode",
            ));
        }
        validate_memcached_key(key)?;
        let exptime = encode_memcached_exptime(ttl_seconds, current_unix_secs())?;

        // Match Redis string write semantics: unwrap JSON string literals, keep raw JSON/text otherwise.
        let payload_text = match serde_json::from_str::<serde_json::Value>(value_json) {
            Ok(serde_json::Value::String(s)) => s,
            _ => value_json.to_string(),
        };

        let reply = self
            .execute_raw_storage_cmd(ctx, "set", key, 0, exptime, payload_text.as_bytes())
            .await?;
        if reply == "STORED" {
            Ok(())
        } else {
            Err(CairnError::protocol(format!(
                "Memcached set failed: {}",
                Redactor::redact(&reply)
            )))
        }
    }

    async fn update_ttl(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Memcached update_ttl is blocked in read-only mode",
            ));
        }
        validate_memcached_key(key)?;
        let exptime = encode_memcached_exptime(ttl_seconds, current_unix_secs())?;
        let req = format!("touch {key} {exptime}\r\n");

        let reply = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(req.as_bytes()).await?;
                    conn.read_line_bounded().await
                })
            })
            .await?;

        match reply.as_str() {
            "TOUCHED" => Ok(true),
            "NOT_FOUND" => Ok(false),
            _ => Err(CairnError::protocol(format!(
                "Memcached touch failed: {}",
                Redactor::redact(&reply)
            ))),
        }
    }

    async fn delete_keys(&self, ctx: &ExecutionContext, keys: &[String]) -> CairnResult<u64> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.opts.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Memcached delete_keys is blocked in read-only mode",
            ));
        }
        if keys.is_empty() {
            return Ok(0);
        }
        // Validate EVERY key upfront before issuing any delete over the wire.
        for key in keys {
            validate_memcached_key(key)?;
        }

        let mut deleted = 0u64;
        for key in keys {
            let req = format!("delete {key}\r\n");
            let reply = self
                .with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(req.as_bytes()).await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?;
            match reply.as_str() {
                "DELETED" => deleted += 1,
                "NOT_FOUND" => {}
                _ => {
                    return Err(CairnError::protocol(format!(
                        "Memcached delete failed: {}",
                        Redactor::redact(&reply)
                    )));
                }
            }
        }
        Ok(deleted)
    }

    async fn execute_command(
        &self,
        ctx: &ExecutionContext,
        command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let Some(verb_raw) = command.first() else {
            return Err(CairnError::invalid_input(
                "Memcached command cannot be empty",
            ));
        };
        validate_memcached_token(verb_raw)?;
        let verb = verb_raw.to_ascii_uppercase();

        let effective_ro = self.opts.read_only || ctx.read_only;
        let mut effective_ctx = ctx.clone();
        effective_ctx.read_only = effective_ro;

        let decision = self
            .policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: effective_ctx,
                engine: EngineId::Memcached,
                command: command.to_vec(),
            })
            .await?;

        match decision {
            PolicyDecision::Allow => {}
            PolicyDecision::Deny { reason } => {
                if effective_ro {
                    return Err(CairnError::read_only_violation(reason));
                }
                return Err(CairnError::policy_denied(reason));
            }
            PolicyDecision::RequireConfirmation { reason } => {
                return Err(CairnError::confirmation_required(reason));
            }
        }

        // Defense-in-depth driver-level Read-Only & dangerous-command enforcement.
        if effective_ro && !is_memcached_read_only_command(command) {
            return Err(CairnError::read_only_violation(format!(
                "Memcached command `{verb}` is blocked in read-only mode"
            )));
        }
        if matches!(verb.as_str(), "FLUSH_ALL" | "SHUTDOWN") && !ctx.confirmed_dangerous {
            return Err(CairnError::confirmation_required(format!(
                "Memcached command `{verb}` requires explicit confirmation"
            )));
        }

        let started = Instant::now();
        let reply_text = match verb.as_str() {
            "VERSION" => {
                if command.len() != 1 {
                    return Err(CairnError::invalid_input("VERSION takes no arguments"));
                }
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(b"version\r\n").await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?
            }
            "GET" | "GETS" => {
                if command.len() < 2 {
                    return Err(CairnError::invalid_input(format!(
                        "{verb} requires at least one key"
                    )));
                }
                if command.len() - 1 > MAX_MULTI_GET_KEYS {
                    return Err(CairnError::invalid_input(format!(
                        "{verb} accepts at most {MAX_MULTI_GET_KEYS} keys per command"
                    )));
                }
                for k in &command[1..] {
                    validate_memcached_key(k)?;
                }
                let wire = format!(
                    "{} {}\r\n",
                    verb.to_ascii_lowercase(),
                    command[1..].join(" ")
                );
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(wire.as_bytes()).await?;
                        let mut lines = Vec::new();
                        let mut total_bytes = 0usize;
                        loop {
                            let line = conn.read_line_bounded().await?;
                            if line == "END" {
                                break;
                            }
                            if line == "ERROR"
                                || line.starts_with("CLIENT_ERROR")
                                || line.starts_with("SERVER_ERROR")
                            {
                                return Err(CairnError::protocol(Redactor::redact(&line)));
                            }
                            if line.starts_with("VALUE ") {
                                let (ret_key, flags, byte_len, cas) = parse_value_header(&line)?;
                                total_bytes = total_bytes.saturating_add(byte_len);
                                if total_bytes > MAX_MULTI_GET_TOTAL_BYTES {
                                    conn.poison();
                                    return Err(CairnError::protocol(format!(
                                        "Memcached multi-key response exceeded \
                                         {MAX_MULTI_GET_TOTAL_BYTES} bytes"
                                    )));
                                }
                                let raw = conn.read_value_block(byte_len).await?;
                                let val_str = truncate_chars(
                                    &String::from_utf8_lossy(&raw),
                                    MAX_CLI_VALUE_PREVIEW_CHARS,
                                );
                                if let Some(c) = cas {
                                    lines.push(format!(
                                        "{ret_key} (flags={flags}, cas={c}): {val_str}"
                                    ));
                                } else {
                                    lines.push(format!("{ret_key} (flags={flags}): {val_str}"));
                                }
                            }
                        }
                        if lines.is_empty() {
                            Ok("(nil)".to_string())
                        } else {
                            Ok(lines.join("\n"))
                        }
                    })
                })
                .await?
            }
            "STATS" => {
                for tok in &command[1..] {
                    validate_memcached_token(tok)?;
                }
                let wire = if command.len() == 1 {
                    "stats\r\n".to_string()
                } else {
                    let sub_args: Vec<String> = command[1..]
                        .iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    format!("stats {}\r\n", sub_args.join(" "))
                };
                let lines = self
                    .with_conn(ctx, |conn| {
                        Box::pin(async move {
                            conn.write_all_flush(wire.as_bytes()).await?;
                            read_stats_style_response(conn, 10_000).await
                        })
                    })
                    .await?;
                lines.join("\n")
            }
            "LRU_CRAWLER" => {
                if command.len() < 3 || !command[1].eq_ignore_ascii_case("METADUMP") {
                    return Err(CairnError::invalid_input(
                        "Only `LRU_CRAWLER METADUMP <class|all>` is supported",
                    ));
                }
                for tok in &command[1..] {
                    validate_memcached_token(tok)?;
                }
                let wire = format!("lru_crawler metadump {}\r\n", command[2]);
                let lines = self
                    .with_conn(ctx, |conn| {
                        Box::pin(async move {
                            conn.write_all_flush(wire.as_bytes()).await?;
                            let mut lines = Vec::new();
                            loop {
                                let line = conn.read_line_bounded().await?;
                                if line == "END" {
                                    break;
                                }
                                if line == "ERROR"
                                    || line.starts_with("CLIENT_ERROR")
                                    || line.starts_with("SERVER_ERROR")
                                    || line.starts_with("BUSY")
                                {
                                    return Err(CairnError::protocol(Redactor::redact(&line)));
                                }
                                lines.push(line);
                                if lines.len() >= MAX_DISCOVERED_KEYS {
                                    // Remaining metadump lines are unread: drop the socket.
                                    conn.poison();
                                    break;
                                }
                            }
                            Ok(lines)
                        })
                    })
                    .await?;
                lines.join("\n")
            }
            "SET" | "ADD" | "REPLACE" | "APPEND" | "PREPEND" => {
                // Ergonomic CLI syntax:
                //   SET <key> <value>
                //   SET <key> <value> <exptime>
                //   SET <key> <flags> <exptime> <value>
                let (key, flags, exptime, payload) = match command.len() {
                    3 => (command[1].as_str(), 0u32, 0u64, command[2].as_bytes()),
                    4 => {
                        let exp = command[3].parse::<u64>().map_err(|_| {
                            CairnError::invalid_input(format!(
                                "{verb} 4th argument (exptime) must be a non-negative integer"
                            ))
                        })?;
                        (command[1].as_str(), 0u32, exp, command[2].as_bytes())
                    }
                    5 => {
                        let flags = command[2].parse::<u32>().map_err(|_| {
                            CairnError::invalid_input(format!(
                                "{verb} flags argument must be a u32 integer"
                            ))
                        })?;
                        let exp = command[3].parse::<u64>().map_err(|_| {
                            CairnError::invalid_input(format!(
                                "{verb} exptime argument must be a u64 integer"
                            ))
                        })?;
                        (command[1].as_str(), flags, exp, command[4].as_bytes())
                    }
                    _ => {
                        return Err(CairnError::invalid_input(format!(
                            "Usage: {verb} <key> <value> [exptime] OR {verb} <key> <flags> <exptime> <value>"
                        )));
                    }
                };
                self.execute_raw_storage_cmd(ctx, &verb, key, flags, exptime, payload)
                    .await?
            }
            "DELETE" => {
                if command.len() != 2 {
                    return Err(CairnError::invalid_input("Usage: DELETE <key>"));
                }
                validate_memcached_key(&command[1])?;
                let wire = format!("delete {}\r\n", command[1]);
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(wire.as_bytes()).await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?
            }
            "TOUCH" => {
                if command.len() != 3 {
                    return Err(CairnError::invalid_input("Usage: TOUCH <key> <exptime>"));
                }
                validate_memcached_key(&command[1])?;
                let exp = command[2].parse::<u64>().map_err(|_| {
                    CairnError::invalid_input("TOUCH exptime must be a non-negative integer")
                })?;
                let wire = format!("touch {} {exp}\r\n", command[1]);
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(wire.as_bytes()).await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?
            }
            "INCR" | "DECR" => {
                if command.len() != 3 {
                    return Err(CairnError::invalid_input(format!(
                        "Usage: {verb} <key> <delta>"
                    )));
                }
                validate_memcached_key(&command[1])?;
                let delta = command[2].parse::<u64>().map_err(|_| {
                    CairnError::invalid_input(format!(
                        "{verb} delta must be a non-negative integer"
                    ))
                })?;
                let wire = format!("{} {} {delta}\r\n", verb.to_ascii_lowercase(), command[1]);
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(wire.as_bytes()).await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?
            }
            "FLUSH_ALL" => {
                let wire = match command.len() {
                    1 => "flush_all\r\n".to_string(),
                    2 => {
                        let delay = command[1].parse::<u64>().map_err(|_| {
                            CairnError::invalid_input("FLUSH_ALL delay must be a u64 integer")
                        })?;
                        format!("flush_all {delay}\r\n")
                    }
                    _ => return Err(CairnError::invalid_input("Usage: FLUSH_ALL [delay]")),
                };
                self.with_conn(ctx, |conn| {
                    Box::pin(async move {
                        conn.write_all_flush(wire.as_bytes()).await?;
                        conn.read_line_bounded().await
                    })
                })
                .await?
            }
            _ => {
                return Err(CairnError::unsupported(format!(
                    "Memcached command `{verb}` is not supported by cairn ASCII client"
                )));
            }
        };

        Ok(KvCommandOutcome {
            reply_text,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        let lines = self
            .with_conn(ctx, |conn| {
                Box::pin(async move {
                    conn.write_all_flush(b"stats\r\n").await?;
                    read_stats_style_response(conn, 4_096).await
                })
            })
            .await?;

        let parsed = parse_memcached_stats(&lines);
        Ok(build_memcached_metrics_snapshot(&parsed))
    }
}

/// Read a `stats`-family response.
///
/// - Multi-line replies (`STAT ...`, `ITEM ...`, `PREFIX ...`) are collected until `END`, keeping at
///   most `max_lines`; if the cap is hit the socket is poisoned (unread lines remain on the wire).
/// - Single-line replies (`RESET` from `stats reset`, `OK` from `stats detail on|off` /
///   `stats sizes_enable`) are returned immediately instead of waiting for an `END` that never
///   arrives (which previously hung until the I/O timeout).
async fn read_stats_style_response(
    conn: &mut MemcachedConn,
    max_lines: usize,
) -> CairnResult<Vec<String>> {
    let first = conn.read_line_bounded().await?;
    if first == "END" {
        return Ok(Vec::new());
    }
    if is_memcached_error_line(&first) {
        return Err(CairnError::protocol(Redactor::redact(&first)));
    }
    if !is_stats_multiline_prefix(&first) {
        return Ok(vec![first]);
    }

    let mut lines = vec![first];
    loop {
        if lines.len() >= max_lines {
            conn.poison();
            return Ok(lines);
        }
        let line = conn.read_line_bounded().await?;
        if line == "END" {
            return Ok(lines);
        }
        if is_memcached_error_line(&line) {
            conn.poison();
            return Err(CairnError::protocol(Redactor::redact(&line)));
        }
        lines.push(line);
    }
}

fn is_memcached_error_line(line: &str) -> bool {
    line == "ERROR" || line.starts_with("CLIENT_ERROR") || line.starts_with("SERVER_ERROR")
}

fn is_stats_multiline_prefix(line: &str) -> bool {
    line.starts_with("STAT ") || line.starts_with("ITEM ") || line.starts_with("PREFIX ")
}

/// Truncate a string to at most `max_chars` characters (char-boundary safe), appending `…`.
fn truncate_chars(input: &str, max_chars: usize) -> String {
    match input.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => format!("{}…", &input[..byte_idx]),
        None => input.to_string(),
    }
}
