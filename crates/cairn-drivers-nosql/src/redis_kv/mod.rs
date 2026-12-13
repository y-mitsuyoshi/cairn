//! Redis / Valkey driver (`redis >= 1.7`, Pure Rust `rustls`, Standalone / Cluster / Sentinel)
//! implementing `DataSourceDriver` and `KeyValueDriver`.
//!
//! Structural safety guarantees:
//! - Key browsing ALWAYS uses cursor-based `SCAN` with bounded `COUNT` (`1..=1000`).
//! - The driver NEVER generates or auto-executes `KEYS *` under any code path.
//! - Multi-node Cluster `SCAN` iterates deterministically across all primary cluster nodes
//!   via composite cursors (`"<node_idx>:<cursor>"` and lossless `u64` packing).
//! - Lock-free cloning of `MultiplexedConnection` / `ClusterConnection` (zero async Mutex bottleneck).
//! - Collection inspection uses bounded commands (`HSCAN`, `LRANGE`, `SSCAN`, `ZRANGE`, `XRANGE`)
//!   with structured JSON output for `ZSet` and `Stream` (no double-escaping).
//! - Interactive CLI commands pass through `DefaultSafetyPolicy` / `PreExecutionPolicy`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, DataSourceDriver, DefaultSafetyPolicy, EngineId,
    ExecutionContext, ExecutionIntent, HealthStatus, KeyValueDriver, KvCommandOutcome,
    KvKeySummary, KvScanPage, KvTopology, KvValueEntry, KvValueType, Paradigm, PolicyDecision,
    PreExecutionPolicy, Redactor, SecretString, ServerMetricItem, ServerMetricsSnapshot,
    ServerProcessEntry,
};
use futures_util::stream::{self, StreamExt};
use redis::aio::MultiplexedConnection;
use redis::cluster::ClusterClient;
use redis::cluster_async::ClusterConnection;
use redis::cluster_routing::{RoutingInfo, SingleNodeRoutingInfo};
use redis::sentinel::{SentinelClient, SentinelNodeConnectionInfo};
use redis::{Cmd, TlsMode, Value};
use serde::{Deserialize, Serialize, Serializer};

use crate::ensure_rustls_ring_provider;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::KeyValue];

/// Hard upper bound on `SCAN ... COUNT` to prevent blocking production Redis/Valkey event loops.
pub const MAX_SCAN_COUNT: u32 = 1_000;

/// Default connection establishment timeout applied when caller omits `connect_timeout_ms`.
pub const DEFAULT_REDIS_CONNECT_TIMEOUT_MS: u64 = 15_000;

/// Upper bound on a single Redis/Valkey driver operation (command, scan page, inspection).
pub const DEFAULT_REDIS_COMMAND_TIMEOUT_MS: u64 = 60_000;

/// Maximum number of opaque Cluster SCAN cursor tokens retained (oldest evicted first).
const MAX_CLUSTER_CURSOR_TOKENS: usize = 1_024;

/// Maximum number of items fetched per collection inspection call (`LRANGE`/`ZRANGE`/`HSCAN`/`SSCAN`).
pub const MAX_COLLECTION_ITEMS: isize = 200;

/// Maximum number of scanned keys enriched with `TYPE`/`TTL` per page.
const MAX_ENRICH_KEYS: usize = 100;

/// Maximum concurrent per-key `TYPE`/`TTL` enrichment tasks on Cluster connections.
const CLUSTER_ENRICH_CONCURRENCY: usize = 8;

/// Maximum raw 48-bit node cursor that fits directly inside a bit-packed `u64` cluster cursor.
const CLUSTER_CURSOR_MASK: u64 = (1u64 << 48) - 1;
const CLUSTER_TOKEN_BIT: u64 = 1u64 << 63;

/// Redis / Valkey deployment topology configuration.
///
/// Implements a custom redacted `Debug` so inline URL credentials and Sentinel passwords never
/// leak, and redacts inline URL credentials on serialization (the Sentinel password is never
/// serialized).
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RedisTopologyConfig {
    Standalone {
        #[serde(serialize_with = "serialize_redacted_url")]
        url: String,
    },
    Cluster {
        #[serde(serialize_with = "serialize_redacted_urls")]
        nodes: Vec<String>,
    },
    Sentinel {
        #[serde(serialize_with = "serialize_redacted_urls")]
        sentinels: Vec<String>,
        service_name: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(skip_serializing)]
        password: Option<String>,
    },
}

fn serialize_redacted_url<S: Serializer>(url: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&Redactor::redact(url))
}

fn serialize_redacted_urls<S: Serializer>(
    urls: &[String],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let redacted: Vec<String> = urls.iter().map(|u| Redactor::redact(u)).collect();
    redacted.serialize(serializer)
}

/// Returns `true` when ANY of the supplied Redis URLs uses the TLS `rediss://` scheme.
pub fn sentinel_urls_require_tls(urls: &[String]) -> bool {
    urls.iter().any(|u| {
        u.trim()
            .get(..9)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("rediss://"))
    })
}

/// Build the per-node (master/replica) connection info used by Sentinel clients.
///
/// Enforces `TlsMode::Secure` whenever ANY sentinel URL uses `rediss://`, so credentials are
/// never downgraded to cleartext TCP when connecting to the discovered master/replica.
pub fn build_sentinel_node_connection_info(
    sentinels: &[String],
    username: Option<&str>,
    password: Option<&SecretString>,
) -> SentinelNodeConnectionInfo {
    let mut conn_info = redis::RedisConnectionInfo::default();
    if let Some(user) = username.map(str::trim).filter(|u| !u.is_empty()) {
        conn_info = conn_info.set_username(user);
    }
    if let Some(pass) = password.filter(|p| !p.is_empty()) {
        conn_info = conn_info.set_password(pass.expose());
    }
    let mut node_info = SentinelNodeConnectionInfo::default().set_redis_connection_info(conn_info);
    if sentinel_urls_require_tls(sentinels) {
        node_info = node_info.set_tls_mode(TlsMode::Secure);
    }
    node_info
}

impl fmt::Debug for RedisTopologyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standalone { url } => f
                .debug_struct("Standalone")
                .field("url", &Redactor::redact(url))
                .finish(),
            Self::Cluster { nodes } => {
                let redacted: Vec<String> = nodes.iter().map(|n| Redactor::redact(n)).collect();
                f.debug_struct("Cluster").field("nodes", &redacted).finish()
            }
            Self::Sentinel {
                sentinels,
                service_name,
                username,
                password,
            } => {
                let redacted: Vec<String> = sentinels.iter().map(|s| Redactor::redact(s)).collect();
                f.debug_struct("Sentinel")
                    .field("sentinels", &redacted)
                    .field("service_name", service_name)
                    .field("username", username)
                    .field("password", &password.as_ref().map(|_| "[REDACTED]"))
                    .finish()
            }
        }
    }
}

/// Connection configuration for Redis / Valkey.
#[derive(Clone)]
pub struct RedisConnectOptions {
    pub engine: EngineId,
    pub topology: RedisTopologyConfig,
    pub read_only: bool,
    pub connect_timeout_ms: Option<u64>,
}

impl fmt::Debug for RedisConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisConnectOptions")
            .field("engine", &self.engine)
            .field("topology", &self.topology)
            .field("read_only", &self.read_only)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

#[derive(Clone)]
enum RedisConnHandle {
    Standalone(MultiplexedConnection),
    Cluster(ClusterConnection),
}

impl RedisConnHandle {
    async fn query_value(&mut self, cmd: &Cmd) -> CairnResult<Value> {
        match self {
            Self::Standalone(conn) => cmd.query_async(conn).await.map_err(map_redis_error),
            Self::Cluster(conn) => cmd.query_async(conn).await.map_err(map_redis_error),
        }
    }
}

/// Encode a multi-node Cluster SCAN cursor into canonical `"<node_idx>:<cursor>"` format.
pub fn encode_cluster_cursor(node_idx: usize, node_cursor: u64) -> String {
    format!("{node_idx}:{node_cursor}")
}

/// Decode a Cluster SCAN cursor from `"<node_idx>:<cursor>"` (or plain `"<cursor>"` as node 0).
pub fn decode_cluster_cursor(raw: &str) -> CairnResult<(usize, u64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok((0, 0));
    }
    if let Some((node_str, cur_str)) = trimmed.split_once(':') {
        let node_idx = node_str.parse::<usize>().map_err(|_| {
            CairnError::invalid_input(format!("invalid cluster cursor node index `{node_str}`"))
        })?;
        let cursor = cur_str.parse::<u64>().map_err(|_| {
            CairnError::invalid_input(format!("invalid cluster cursor value `{cur_str}`"))
        })?;
        Ok((node_idx, cursor))
    } else {
        let cursor = trimmed
            .parse::<u64>()
            .map_err(|_| CairnError::invalid_input(format!("invalid SCAN cursor `{trimmed}`")))?;
        Ok((0, cursor))
    }
}

/// Pack `(node_idx, node_cursor)` into a single `u64` cursor for `KvScanPage::next_cursor`
/// when `node_idx < 32768` and `node_cursor < 2^48`.
pub fn pack_cluster_cursor_u64(node_idx: usize, node_cursor: u64) -> Option<u64> {
    if node_idx >= 32_768 || node_cursor > CLUSTER_CURSOR_MASK {
        return None;
    }
    Some(((node_idx as u64) << 48) | node_cursor)
}

/// Unpack a bit-packed `u64` cluster cursor into `(node_idx, node_cursor)`.
pub fn unpack_cluster_cursor_u64(packed: u64) -> (usize, u64) {
    let node_idx = ((packed & !CLUSTER_TOKEN_BIT) >> 48) as usize;
    let node_cursor = packed & CLUSTER_CURSOR_MASK;
    (node_idx, node_cursor)
}

fn parse_host_port_from_url(url: &str) -> Option<(String, u16)> {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);

    if host_port.is_empty() {
        return None;
    }

    if let Some(stripped) = host_port.strip_prefix('[') {
        let (ipv6, rest) = stripped.split_once(']')?;
        let port = rest
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(6379);
        return Some((ipv6.to_string(), port));
    }

    if let Some((h, p_str)) = host_port.rsplit_once(':') {
        if let Ok(port) = p_str.parse::<u16>() {
            return Some((h.to_string(), port));
        }
    }
    Some((host_port.to_string(), 6379))
}

fn parse_cluster_slots_primaries(val: &Value) -> Vec<(String, u16)> {
    let Value::Array(slots) = val else {
        return Vec::new();
    };
    let mut primaries = BTreeSet::new();
    for entry in slots {
        let Value::Array(parts) = entry else {
            continue;
        };
        // Entry shape: [start_slot, end_slot, [primary_host, primary_port, ...], ...]
        let Some(Value::Array(master_info)) = parts.get(2) else {
            continue;
        };
        if master_info.len() < 2 {
            continue;
        }
        let host = value_to_string(&master_info[0]);
        let port_res = match &master_info[1] {
            Value::Int(p) => u16::try_from(*p).ok(),
            other => value_to_string(other).parse::<u16>().ok(),
        };
        if let Some(port) = port_res {
            if !host.is_empty() {
                primaries.insert((host, port));
            }
        }
    }
    primaries.into_iter().collect()
}

fn parse_initial_db_from_url(url: &str) -> u8 {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let path_and_query = without_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let path = path_and_query.split(['?', '#']).next().unwrap_or("").trim();
    path.parse::<u8>().unwrap_or(0)
}

/// Validated Redis/Valkey write payload parsed strictly BEFORE mutating any key.
#[derive(Debug, Clone, PartialEq)]
pub enum ValidatedKvWrite {
    String(String),
    Hash(Vec<(String, String)>),
    List(Vec<String>),
    Set(Vec<String>),
    ZSet(Vec<(String, f64)>),
    Stream(Vec<(String, String)>),
}

/// Validate a Redis/Valkey write payload strictly upfront so malformed JSON or invalid
/// ZSet scores NEVER delete an existing key.
pub fn validate_kv_write_payload(
    value_type: KvValueType,
    value_json: &str,
) -> CairnResult<ValidatedKvWrite> {
    match value_type {
        KvValueType::String => {
            let text = match serde_json::from_str::<serde_json::Value>(value_json) {
                Ok(serde_json::Value::String(s)) => s,
                _ => value_json.to_string(),
            };
            Ok(ValidatedKvWrite::String(text))
        }
        KvValueType::Hash => {
            let parsed: serde_json::Value = serde_json::from_str(value_json).map_err(|e| {
                CairnError::invalid_input(format!("Hash payload must be a JSON object: {e}"))
            })?;
            let serde_json::Value::Object(map) = parsed else {
                return Err(CairnError::invalid_input(
                    "Hash payload must be a JSON object",
                ));
            };
            if map.is_empty() {
                return Err(CairnError::invalid_input(
                    "Hash payload must contain at least one field",
                ));
            }
            let pairs = map
                .into_iter()
                .map(|(field, val)| (field, json_leaf_to_redis_str(&val)))
                .collect();
            Ok(ValidatedKvWrite::Hash(pairs))
        }
        KvValueType::List => {
            let parsed: serde_json::Value = serde_json::from_str(value_json).map_err(|e| {
                CairnError::invalid_input(format!("List payload must be a JSON array: {e}"))
            })?;
            let serde_json::Value::Array(items) = parsed else {
                return Err(CairnError::invalid_input(
                    "List payload must be a JSON array",
                ));
            };
            if items.is_empty() {
                return Err(CairnError::invalid_input(
                    "List payload must contain at least one element",
                ));
            }
            Ok(ValidatedKvWrite::List(
                items.iter().map(json_leaf_to_redis_str).collect(),
            ))
        }
        KvValueType::Set => {
            let parsed: serde_json::Value = serde_json::from_str(value_json).map_err(|e| {
                CairnError::invalid_input(format!("Set payload must be a JSON array: {e}"))
            })?;
            let serde_json::Value::Array(items) = parsed else {
                return Err(CairnError::invalid_input(
                    "Set payload must be a JSON array",
                ));
            };
            if items.is_empty() {
                return Err(CairnError::invalid_input(
                    "Set payload must contain at least one member",
                ));
            }
            Ok(ValidatedKvWrite::Set(
                items.iter().map(json_leaf_to_redis_str).collect(),
            ))
        }
        KvValueType::ZSet => {
            let parsed: serde_json::Value = serde_json::from_str(value_json).map_err(|e| {
                CairnError::invalid_input(format!(
                    "ZSet payload must be a JSON array of {{member, score}} objects: {e}"
                ))
            })?;
            let serde_json::Value::Array(items) = parsed else {
                return Err(CairnError::invalid_input(
                    "ZSet payload must be a JSON array",
                ));
            };
            if items.is_empty() {
                return Err(CairnError::invalid_input(
                    "ZSet payload must contain at least one member",
                ));
            }
            let mut entries = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let obj = item.as_object().ok_or_else(|| {
                    CairnError::invalid_input(format!(
                        "ZSet entry {idx} must be a JSON object with `member` and `score`"
                    ))
                })?;
                let member = obj
                    .get("member")
                    .map(json_leaf_to_redis_str)
                    .ok_or_else(|| {
                        CairnError::invalid_input(format!(
                            "ZSet entry {idx} missing `member` field"
                        ))
                    })?;
                let raw_score = obj.get("score").ok_or_else(|| {
                    CairnError::invalid_input(format!("ZSet entry {idx} missing `score` field"))
                })?;
                let score = match raw_score {
                    serde_json::Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
                    serde_json::Value::String(s) => {
                        s.trim().parse::<f64>().ok().filter(|f| f.is_finite())
                    }
                    _ => None,
                }
                .ok_or_else(|| {
                    CairnError::invalid_input(format!(
                        "ZSet entry {idx} has non-numeric or non-finite score `{raw_score}`"
                    ))
                })?;
                entries.push((member, score));
            }
            Ok(ValidatedKvWrite::ZSet(entries))
        }
        KvValueType::Stream => {
            let parsed: serde_json::Value = serde_json::from_str(value_json).map_err(|e| {
                CairnError::invalid_input(format!(
                    "Stream entry payload must be a JSON object of field/value pairs: {e}"
                ))
            })?;
            let serde_json::Value::Object(map) = parsed else {
                return Err(CairnError::invalid_input(
                    "Stream entry payload must be a JSON object",
                ));
            };
            if map.is_empty() {
                return Err(CairnError::invalid_input(
                    "Stream entry must contain at least one field",
                ));
            }
            let pairs = map
                .into_iter()
                .map(|(field, val)| (field, json_leaf_to_redis_str(&val)))
                .collect();
            Ok(ValidatedKvWrite::Stream(pairs))
        }
        KvValueType::Unknown => Err(CairnError::invalid_input(
            "cannot write Key-Value entry with unknown value_type",
        )),
    }
}

/// Parsed snapshot of Redis / Valkey `INFO` output.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedRedisInfo {
    pub fields: BTreeMap<String, String>,
    pub keyspace_dbs: BTreeMap<String, (u64, u64)>,
}

/// Parse Redis / Valkey `INFO` text into key-value fields and per-DB keyspace `(keys, expires)` counts.
pub fn parse_redis_info(raw: &str) -> ParsedRedisInfo {
    let mut out = ParsedRedisInfo::default();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let k = key.trim();
        let v = val.trim();
        out.fields.insert(k.to_string(), v.to_string());

        if k.starts_with("db") && k[2..].chars().all(|c| c.is_ascii_digit()) && k.len() > 2 {
            let mut keys = 0u64;
            let mut expires = 0u64;
            for part in v.split(',') {
                if let Some((pk, pv)) = part.split_once('=') {
                    if pk.trim() == "keys" {
                        keys = pv.trim().parse::<u64>().unwrap_or(0);
                    } else if pk.trim() == "expires" {
                        expires = pv.trim().parse::<u64>().unwrap_or(0);
                    }
                }
            }
            out.keyspace_dbs.insert(k.to_string(), (keys, expires));
        }
    }
    out
}

/// Parsed line from Redis / Valkey `CLIENT LIST`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRedisClient {
    pub id: String,
    pub user: Option<String>,
    pub addr: Option<String>,
    pub db: Option<String>,
    pub cmd: Option<String>,
    pub flags: Option<String>,
    pub age_secs: Option<u64>,
    pub raw_redacted: String,
}

/// Parse Redis / Valkey `CLIENT LIST` lines into structured client descriptors.
pub fn parse_redis_client_list(raw: &str) -> Vec<ParsedRedisClient> {
    let mut clients = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut id = String::new();
        let mut user = None;
        let mut addr = None;
        let mut db = None;
        let mut cmd = None;
        let mut flags = None;
        let mut age_secs = None;
        for token in trimmed.split_whitespace() {
            let Some((k, v)) = token.split_once('=') else {
                continue;
            };
            match k {
                "id" => id = v.to_string(),
                "user" if !v.is_empty() => user = Some(v.to_string()),
                "addr" if !v.is_empty() => addr = Some(v.to_string()),
                "db" if !v.is_empty() => db = Some(format!("db{v}")),
                "cmd" if !v.is_empty() => cmd = Some(v.to_string()),
                "flags" if !v.is_empty() => flags = Some(v.to_string()),
                "age" => age_secs = v.parse::<u64>().ok(),
                _ => {}
            }
        }
        if id.is_empty() {
            id = format!("client-{}", clients.len() + 1);
        }
        clients.push(ParsedRedisClient {
            id,
            user,
            addr,
            db,
            cmd,
            flags,
            age_secs,
            raw_redacted: Redactor::redact(trimmed),
        });
    }
    clients
}

/// Pure-Rust async Redis / Valkey driver supporting Standalone, Cluster, and Sentinel.
pub struct RedisDriver {
    engine: EngineId,
    topology: KvTopology,
    conn: RwLock<Option<RedisConnHandle>>,
    cluster_nodes: Vec<(String, u16)>,
    cluster_cursor_tokens: Mutex<BTreeMap<u64, (usize, u64)>>,
    next_cursor_token: AtomicU64,
    selected_db: AtomicU8,
    read_only: bool,
    disconnected: AtomicBool,
    command_timeout: Duration,
    policy: DefaultSafetyPolicy,
}

impl RedisDriver {
    pub async fn connect(opts: RedisConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let connect_timeout = Duration::from_millis(
            opts.connect_timeout_ms
                .filter(|&ms| ms > 0)
                .unwrap_or(DEFAULT_REDIS_CONNECT_TIMEOUT_MS),
        );

        let engine = match opts.engine {
            EngineId::Valkey => EngineId::Valkey,
            _ => EngineId::Redis,
        };

        let read_only = opts.read_only;
        let topology_cfg = opts.topology;

        let connect_fut = async {
            match topology_cfg {
                RedisTopologyConfig::Standalone { url } => {
                    // Take ownership of the (possibly credential-bearing) URL inside a zeroizing
                    // buffer so the original heap allocation is wiped once connected.
                    let url = SecretString::new(url);
                    let initial_db = parse_initial_db_from_url(url.expose());
                    let client = redis::Client::open(url.expose()).map_err(map_redis_error)?;
                    let conn = client
                        .get_multiplexed_async_connection()
                        .await
                        .map_err(map_redis_error)?;
                    Ok::<_, CairnError>((
                        KvTopology::Standalone,
                        RedisConnHandle::Standalone(conn),
                        Vec::new(),
                        initial_db,
                    ))
                }
                RedisTopologyConfig::Cluster { nodes } => {
                    let fallback_nodes: Vec<(String, u16)> = nodes
                        .iter()
                        .filter_map(|u| parse_host_port_from_url(u))
                        .collect();
                    let client = ClusterClient::new(nodes).map_err(map_redis_error)?;
                    let mut conn = client
                        .get_async_connection()
                        .await
                        .map_err(map_redis_error)?;
                    let discovered = match redis::cmd("CLUSTER")
                        .arg("SLOTS")
                        .query_async::<Value>(&mut conn)
                        .await
                    {
                        Ok(val) => {
                            let parsed = parse_cluster_slots_primaries(&val);
                            if parsed.is_empty() {
                                fallback_nodes
                            } else {
                                parsed
                            }
                        }
                        Err(_) => fallback_nodes,
                    };
                    Ok((
                        KvTopology::Cluster,
                        RedisConnHandle::Cluster(conn),
                        discovered,
                        0u8,
                    ))
                }
                RedisTopologyConfig::Sentinel {
                    sentinels,
                    service_name,
                    username,
                    password,
                } => {
                    // Move the Sentinel password into a zeroizing buffer immediately.
                    let password = password.map(SecretString::new);
                    let node_info = build_sentinel_node_connection_info(
                        &sentinels,
                        username.as_deref(),
                        password.as_ref(),
                    );

                    let conn = if read_only {
                        // Prefer Replica in Read-Only mode, falling back to Master + client-side
                        // Read-Only guard when no replica is provisioned or reachable.
                        let replica_budget = connect_timeout
                            .checked_div(2)
                            .unwrap_or(connect_timeout)
                            .max(Duration::from_millis(100))
                            .min(connect_timeout);
                        let replica_attempt = SentinelClient::build(
                            sentinels.clone(),
                            service_name.clone(),
                            Some(node_info.clone()),
                            redis::sentinel::SentinelServerType::Replica,
                        );
                        let replica_conn = match replica_attempt {
                            Ok(mut client) => {
                                tokio::time::timeout(replica_budget, client.get_async_connection())
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                            }
                            Err(_) => None,
                        };
                        match replica_conn {
                            Some(c) => c,
                            None => {
                                let mut master_client = SentinelClient::build(
                                    sentinels,
                                    service_name,
                                    Some(node_info),
                                    redis::sentinel::SentinelServerType::Master,
                                )
                                .map_err(map_redis_error)?;
                                master_client
                                    .get_async_connection()
                                    .await
                                    .map_err(map_redis_error)?
                            }
                        }
                    } else {
                        let mut sentinel_client = SentinelClient::build(
                            sentinels,
                            service_name,
                            Some(node_info),
                            redis::sentinel::SentinelServerType::Master,
                        )
                        .map_err(map_redis_error)?;
                        sentinel_client
                            .get_async_connection()
                            .await
                            .map_err(map_redis_error)?
                    };
                    Ok((
                        KvTopology::Sentinel,
                        RedisConnHandle::Standalone(conn),
                        Vec::new(),
                        0u8,
                    ))
                }
            }
        };

        let (topology, handle, cluster_nodes, initial_db) =
            tokio::time::timeout(connect_timeout, connect_fut)
                .await
                .map_err(|_| {
                    CairnError::timeout(format!(
                        "Redis/Valkey connection timed out after {} ms",
                        connect_timeout.as_millis()
                    ))
                })??;

        Ok(Self {
            engine,
            topology,
            conn: RwLock::new(Some(handle)),
            cluster_nodes,
            cluster_cursor_tokens: Mutex::new(BTreeMap::new()),
            next_cursor_token: AtomicU64::new(1),
            selected_db: AtomicU8::new(initial_db),
            read_only,
            disconnected: AtomicBool::new(false),
            command_timeout: Duration::from_millis(DEFAULT_REDIS_COMMAND_TIMEOUT_MS),
            policy: DefaultSafetyPolicy::new(),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Returns `true` once `disconnect()` has been called.
    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::SeqCst)
    }

    /// Clone the live connection handle, failing cleanly after `disconnect()`.
    fn handle(&self) -> CairnResult<RedisConnHandle> {
        if self.is_disconnected() {
            return Err(CairnError::network("Redis/Valkey driver is disconnected"));
        }
        self.conn
            .read()
            .map_err(|_| CairnError::internal("redis connection lock poisoned"))?
            .clone()
            .ok_or_else(|| CairnError::network("Redis/Valkey driver is disconnected"))
    }

    /// Run a driver operation bounded by the command timeout and `ctx.cancel`.
    async fn guarded<T, F>(&self, ctx: &ExecutionContext, fut: F) -> CairnResult<T>
    where
        F: std::future::Future<Output = CairnResult<T>>,
    {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.is_disconnected() {
            return Err(CairnError::network("Redis/Valkey driver is disconnected"));
        }
        let timeout = self.command_timeout;
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(CairnError::Cancelled),
            res = tokio::time::timeout(timeout, fut) => match res {
                Ok(inner) => inner,
                Err(_) => Err(CairnError::timeout(format!(
                    "Redis/Valkey operation timed out after {} ms",
                    timeout.as_millis()
                ))),
            },
        }
    }

    fn resolve_cluster_cursor_u64(&self, cursor: u64) -> CairnResult<(usize, u64)> {
        if (cursor & CLUSTER_TOKEN_BIT) != 0 {
            return self
                .cluster_cursor_tokens
                .lock()
                .ok()
                .and_then(|guard| guard.get(&cursor).copied())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Redis Cluster SCAN cursor token expired or unknown; restart the scan \
                         from cursor 0 (or use the lossless string cursor token)",
                    )
                });
        }
        Ok(unpack_cluster_cursor_u64(cursor))
    }

    fn encode_next_cluster_cursor_u64(&self, node_idx: usize, node_cursor: u64) -> u64 {
        if node_idx == 0 && node_cursor == 0 {
            return 0;
        }
        if let Some(packed) = pack_cluster_cursor_u64(node_idx, node_cursor) {
            return packed;
        }
        let token = CLUSTER_TOKEN_BIT | self.next_cursor_token.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.cluster_cursor_tokens.lock() {
            // Tokens increase monotonically, so evict the OLDEST entries first (never clear all,
            // which would reset in-flight scans to cursor 0 and loop forever).
            while guard.len() >= MAX_CLUSTER_CURSOR_TOKENS {
                if guard.pop_first().is_none() {
                    break;
                }
            }
            guard.insert(token, (node_idx, node_cursor));
        }
        token
    }

    async fn enrich_scanned_keys(&self, raw_keys: Vec<String>) -> Vec<KvKeySummary> {
        let mut summaries: Vec<KvKeySummary> = raw_keys
            .into_iter()
            .map(|key| KvKeySummary {
                key,
                value_type: None,
                ttl_seconds: None,
            })
            .collect();

        if summaries.is_empty() {
            return summaries;
        }

        let Ok(handle) = self.handle() else {
            return summaries;
        };
        match handle {
            RedisConnHandle::Standalone(mut conn) => {
                // Bounded pipelined TYPE/TTL enrichment on Standalone/Sentinel (1 round-trip).
                let enrich_len = summaries.len().min(MAX_ENRICH_KEYS);
                let mut pipe = redis::pipe();
                for item in summaries.iter().take(enrich_len) {
                    pipe.cmd("TYPE").arg(&item.key);
                    pipe.cmd("TTL").arg(&item.key);
                }
                if let Ok(replies) = pipe.query_async::<Vec<Value>>(&mut conn).await {
                    if replies.len() == enrich_len * 2 {
                        for (idx, summary) in summaries.iter_mut().take(enrich_len).enumerate() {
                            let ty_val = &replies[idx * 2];
                            let ttl_val = &replies[idx * 2 + 1];
                            let parsed_ty = parse_kv_type(&value_to_string(ty_val));
                            if parsed_ty != KvValueType::Unknown {
                                summary.value_type = Some(parsed_ty);
                            }
                            if let Value::Int(secs) = ttl_val {
                                summary.ttl_seconds = (*secs >= 0).then_some(*secs);
                            }
                        }
                    }
                }
            }
            RedisConnHandle::Cluster(cluster_conn) => {
                // Bounded concurrent per-key TYPE/TTL enrichment on Cluster connections
                // (avoids CROSSSLOT while keeping lock-free multiplexed throughput).
                let enrich_len = summaries.len().min(MAX_ENRICH_KEYS);
                let targets: Vec<(usize, String)> = summaries
                    .iter()
                    .take(enrich_len)
                    .enumerate()
                    .map(|(i, s)| (i, s.key.clone()))
                    .collect();

                let enriched: Vec<(usize, Option<KvValueType>, Option<i64>)> =
                    stream::iter(targets.into_iter().map(|(idx, key)| {
                        let mut c = cluster_conn.clone();
                        async move {
                            let ty = redis::cmd("TYPE")
                                .arg(&key)
                                .query_async::<Value>(&mut c)
                                .await
                                .ok()
                                .map(|v| parse_kv_type(&value_to_string(&v)))
                                .filter(|&t| t != KvValueType::Unknown);
                            let ttl = redis::cmd("TTL")
                                .arg(&key)
                                .query_async::<Value>(&mut c)
                                .await
                                .ok()
                                .and_then(|v| match v {
                                    Value::Int(secs) if secs >= 0 => Some(secs),
                                    _ => None,
                                });
                            (idx, ty, ttl)
                        }
                    }))
                    .buffer_unordered(CLUSTER_ENRICH_CONCURRENCY)
                    .collect()
                    .await;

                for (idx, ty, ttl) in enriched {
                    if let Some(summary) = summaries.get_mut(idx) {
                        summary.value_type = ty;
                        summary.ttl_seconds = ttl;
                    }
                }
            }
        }

        summaries
    }

    async fn scan_cluster_node(
        &self,
        node_idx: usize,
        raw_cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<(Option<(usize, u64)>, Vec<String>)> {
        let RedisConnHandle::Cluster(mut cluster_conn) = self.handle()? else {
            return Err(CairnError::internal(
                "expected cluster handle for cluster scan",
            ));
        };

        if self.cluster_nodes.is_empty() {
            let cmd = build_safe_scan_command(raw_cursor, pattern, count);
            let reply = cmd
                .query_async::<Value>(&mut cluster_conn)
                .await
                .map_err(map_redis_error)?;
            let (next_cur, keys) = parse_scan_reply(reply)?;
            let next_pos = if next_cur == 0 {
                None
            } else {
                Some((0, next_cur))
            };
            return Ok((next_pos, keys));
        }

        if node_idx >= self.cluster_nodes.len() {
            return Ok((None, Vec::new()));
        }

        let (host, port) = &self.cluster_nodes[node_idx];
        let routing = RoutingInfo::SingleNode(SingleNodeRoutingInfo::ByAddress {
            host: host.clone(),
            port: *port,
        });
        let cmd = build_safe_scan_command(raw_cursor, pattern, count);
        let reply = cluster_conn
            .route_command(cmd, routing)
            .await
            .map_err(map_redis_error)?;
        let (node_next_cursor, keys) = parse_scan_reply(reply)?;

        let next_pos = if node_next_cursor != 0 {
            Some((node_idx, node_next_cursor))
        } else if node_idx + 1 < self.cluster_nodes.len() {
            Some((node_idx + 1, 0))
        } else {
            None
        };

        Ok((next_pos, keys))
    }

    /// Cursor-based `SCAN` accepting a composite `"<node_idx>:<cursor>"` cursor string
    /// for multi-node Redis/Valkey Clusters (and plain `"<cursor>"` for Standalone/Sentinel).
    pub async fn scan_keys_composite(
        &self,
        ctx: &ExecutionContext,
        cursor: &str,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<(String, Vec<KvKeySummary>)> {
        self.guarded(ctx, async {
            let (node_idx, raw_cursor) = decode_cluster_cursor(cursor)?;

            match self.handle()? {
                RedisConnHandle::Cluster(_) => {
                    let (next_pos, raw_keys) = self
                        .scan_cluster_node(node_idx, raw_cursor, pattern, count)
                        .await?;
                    let next_str = match next_pos {
                        Some((ni, nc)) => encode_cluster_cursor(ni, nc),
                        None => "0".to_string(),
                    };
                    let keys = self.enrich_scanned_keys(raw_keys).await;
                    Ok((next_str, keys))
                }
                RedisConnHandle::Standalone(mut conn) => {
                    let cmd = build_safe_scan_command(raw_cursor, pattern, count);
                    let reply = cmd
                        .query_async::<Value>(&mut conn)
                        .await
                        .map_err(map_redis_error)?;
                    let (next_cursor, raw_keys) = parse_scan_reply(reply)?;
                    let keys = self.enrich_scanned_keys(raw_keys).await;
                    Ok((next_cursor.to_string(), keys))
                }
            }
        })
        .await
    }

    /// Switch the active logical Redis/Valkey database (`SELECT <db_index>`).
    /// Returns `CairnError::Unsupported` on Cluster topology (Cluster only has DB 0).
    pub async fn select_database_impl(
        &self,
        ctx: &ExecutionContext,
        db_index: u8,
    ) -> CairnResult<()> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        match self.handle()? {
            RedisConnHandle::Cluster(_) => Err(CairnError::unsupported(
                "Redis/Valkey Cluster only supports logical database 0; SELECT is unsupported",
            )),
            RedisConnHandle::Standalone(mut conn) => {
                let _ = redis::cmd("SELECT")
                    .arg(db_index)
                    .query_async::<Value>(&mut conn)
                    .await
                    .map_err(map_redis_error)?;
                self.selected_db.store(db_index, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    pub fn selected_db(&self) -> u8 {
        self.selected_db.load(Ordering::SeqCst)
    }

    /// Execute a server-level diagnostic command (`INFO`, `CLIENT LIST`) routed to node 0 on Cluster.
    async fn query_server_node(&self, cmd: Cmd) -> CairnResult<Value> {
        match self.handle()? {
            RedisConnHandle::Standalone(mut conn) => {
                cmd.query_async(&mut conn).await.map_err(map_redis_error)
            }
            RedisConnHandle::Cluster(mut cluster_conn) => {
                if let Some((host, port)) = self.cluster_nodes.first() {
                    let routing = RoutingInfo::SingleNode(SingleNodeRoutingInfo::ByAddress {
                        host: host.clone(),
                        port: *port,
                    });
                    cluster_conn
                        .route_command(cmd, routing)
                        .await
                        .map_err(map_redis_error)
                } else {
                    cmd.query_async(&mut cluster_conn)
                        .await
                        .map_err(map_redis_error)
                }
            }
        }
    }

    /// Fetch parsed `INFO` diagnostics snapshot from Redis / Valkey.
    pub async fn fetch_parsed_info(&self, ctx: &ExecutionContext) -> CairnResult<ParsedRedisInfo> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let val = self.query_server_node(redis::cmd("INFO")).await?;
        Ok(parse_redis_info(&value_to_string(&val)))
    }

    /// Fetch parsed `CLIENT LIST` entries from Redis / Valkey.
    pub async fn fetch_parsed_clients(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<Vec<ParsedRedisClient>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut cmd = redis::cmd("CLIENT");
        cmd.arg("LIST");
        let val = self.query_server_node(cmd).await?;
        Ok(parse_redis_client_list(&value_to_string(&val)))
    }

    /// Build a structured `ServerMetricsSnapshot` from Redis / Valkey `INFO`.
    pub async fn server_metrics_impl(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<ServerMetricsSnapshot> {
        let info = self.fetch_parsed_info(ctx).await?;
        Ok(build_redis_metrics_snapshot(
            self.engine,
            self.topology,
            self.selected_db(),
            &info,
        ))
    }

    /// Return connected clients parsed from `CLIENT LIST`.
    pub async fn list_clients_impl(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<Vec<ServerProcessEntry>> {
        let parsed = self.fetch_parsed_clients(ctx).await?;
        Ok(parsed
            .into_iter()
            .map(|c| ServerProcessEntry {
                id: c.id,
                user: c.user,
                host: c.addr,
                database: c.db,
                command: c.cmd,
                state: c.flags,
                duration_ms: c.age_secs.map(|s| s.saturating_mul(1_000)),
                info: Some(c.raw_redacted),
            })
            .collect())
    }

    /// Fetch collection cardinality (`HLEN`/`LLEN`/`SCARD`/`ZCARD`/`XLEN`) best-effort.
    async fn fetch_cardinality(
        conn: &mut RedisConnHandle,
        cmd_name: &str,
        key: &str,
    ) -> Option<u64> {
        match conn.query_value(redis::cmd(cmd_name).arg(key)).await {
            Ok(Value::Int(n)) if n >= 0 => Some(n as u64),
            _ => None,
        }
    }

    /// Create or update a key's value across String, Hash, List, Set, ZSet, and Stream types.
    ///
    /// Strictly validates ALL inputs before sending any command to Redis, and executes
    /// `DEL` + write + `EXPIRE` atomically inside `MULTI`/`EXEC` on Standalone/Sentinel.
    pub async fn set_value_impl(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        value_type: KvValueType,
        value_json: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<()> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Redis/Valkey set_value is blocked in read-only mode",
            ));
        }
        if let Some(secs) = ttl_seconds {
            if secs <= 0 {
                return Err(CairnError::invalid_input(
                    "TTL must be a positive number of seconds (pass null/None to clear TTL)",
                ));
            }
        }

        // Validate 100% of payload upfront before mutating Redis.
        let validated = validate_kv_write_payload(value_type, value_json)?;

        match validated {
            ValidatedKvWrite::String(text) => {
                let mut cmd = redis::cmd("SET");
                cmd.arg(key).arg(text);
                if let Some(ttl) = ttl_seconds {
                    cmd.arg("EX").arg(ttl);
                }
                let mut conn = self.handle()?;
                let _ = conn.query_value(&cmd).await?;
                Ok(())
            }
            ValidatedKvWrite::Stream(fields) => {
                let mut write_cmd = redis::cmd("XADD");
                write_cmd.arg(key).arg("*");
                for (field, val) in fields {
                    write_cmd.arg(field).arg(val);
                }
                match self.handle()? {
                    RedisConnHandle::Standalone(mut conn) => {
                        if let Some(ttl) = ttl_seconds {
                            let mut pipe = redis::pipe();
                            pipe.atomic();
                            pipe.add_command(write_cmd).ignore();
                            pipe.cmd("EXPIRE").arg(key).arg(ttl).ignore();
                            pipe.query_async::<()>(&mut conn)
                                .await
                                .map_err(map_redis_error)?;
                        } else {
                            let _ = write_cmd
                                .query_async::<Value>(&mut conn)
                                .await
                                .map_err(map_redis_error)?;
                        }
                    }
                    RedisConnHandle::Cluster(mut conn) => {
                        let _ = write_cmd
                            .query_async::<Value>(&mut conn)
                            .await
                            .map_err(map_redis_error)?;
                        if let Some(ttl) = ttl_seconds {
                            let _ = redis::cmd("EXPIRE")
                                .arg(key)
                                .arg(ttl)
                                .query_async::<Value>(&mut conn)
                                .await
                                .map_err(map_redis_error)?;
                        }
                    }
                }
                Ok(())
            }
            other => {
                let write_cmd = match other {
                    ValidatedKvWrite::Hash(pairs) => {
                        let mut cmd = redis::cmd("HSET");
                        cmd.arg(key);
                        for (field, val) in pairs {
                            cmd.arg(field).arg(val);
                        }
                        cmd
                    }
                    ValidatedKvWrite::List(items) => {
                        let mut cmd = redis::cmd("RPUSH");
                        cmd.arg(key);
                        for item in items {
                            cmd.arg(item);
                        }
                        cmd
                    }
                    ValidatedKvWrite::Set(members) => {
                        let mut cmd = redis::cmd("SADD");
                        cmd.arg(key);
                        for member in members {
                            cmd.arg(member);
                        }
                        cmd
                    }
                    ValidatedKvWrite::ZSet(entries) => {
                        let mut cmd = redis::cmd("ZADD");
                        cmd.arg(key);
                        for (member, score) in entries {
                            cmd.arg(score).arg(member);
                        }
                        cmd
                    }
                    ValidatedKvWrite::String(_) | ValidatedKvWrite::Stream(_) => {
                        return Err(CairnError::internal("unreachable kv write variant"));
                    }
                };

                match self.handle()? {
                    RedisConnHandle::Standalone(mut conn) => {
                        let mut pipe = redis::pipe();
                        pipe.atomic();
                        pipe.cmd("DEL").arg(key).ignore();
                        pipe.add_command(write_cmd).ignore();
                        if let Some(ttl) = ttl_seconds {
                            pipe.cmd("EXPIRE").arg(key).arg(ttl).ignore();
                        }
                        pipe.query_async::<()>(&mut conn)
                            .await
                            .map_err(map_redis_error)?;
                    }
                    RedisConnHandle::Cluster(mut conn) => {
                        let _ = redis::cmd("DEL")
                            .arg(key)
                            .query_async::<Value>(&mut conn)
                            .await
                            .map_err(map_redis_error)?;
                        let _ = write_cmd
                            .query_async::<Value>(&mut conn)
                            .await
                            .map_err(map_redis_error)?;
                        if let Some(ttl) = ttl_seconds {
                            let _ = redis::cmd("EXPIRE")
                                .arg(key)
                                .arg(ttl)
                                .query_async::<Value>(&mut conn)
                                .await
                                .map_err(map_redis_error)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// Update a key's TTL (`EXPIRE` when `Some(secs > 0)`, or `PERSIST` when `None`).
    /// Rejects `Some(secs)` where `secs <= 0` to prevent accidental `EXPIRE key 0` key deletion.
    pub async fn update_ttl_impl(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Redis/Valkey update_ttl is blocked in read-only mode",
            ));
        }
        let mut conn = self.handle()?;
        let reply = match ttl_seconds {
            Some(secs) if secs <= 0 => {
                return Err(CairnError::invalid_input(
                    "TTL must be a positive number of seconds (pass null/None to clear TTL via PERSIST)",
                ));
            }
            Some(secs) => {
                conn.query_value(redis::cmd("EXPIRE").arg(key).arg(secs))
                    .await?
            }
            None => conn.query_value(redis::cmd("PERSIST").arg(key)).await?,
        };
        Ok(matches!(reply, Value::Int(1) | Value::Boolean(true)))
    }

    /// Delete one or more keys safely (per-key on Cluster to avoid `CROSSSLOT` errors).
    pub async fn delete_keys_impl(
        &self,
        ctx: &ExecutionContext,
        keys: &[String],
    ) -> CairnResult<u64> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "Redis/Valkey delete_keys is blocked in read-only mode",
            ));
        }
        if keys.is_empty() {
            return Ok(0);
        }

        match self.handle()? {
            RedisConnHandle::Cluster(mut conn) => {
                let mut total = 0u64;
                for key in keys {
                    if ctx.cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let reply = redis::cmd("DEL")
                        .arg(key)
                        .query_async::<Value>(&mut conn)
                        .await
                        .map_err(map_redis_error)?;
                    if let Value::Int(n) = reply {
                        total = total.saturating_add(u64::try_from(n).unwrap_or(0));
                    }
                }
                Ok(total)
            }
            RedisConnHandle::Standalone(mut conn) => {
                let mut cmd = redis::cmd("DEL");
                for key in keys {
                    cmd.arg(key);
                }
                let reply = cmd
                    .query_async::<Value>(&mut conn)
                    .await
                    .map_err(map_redis_error)?;
                match reply {
                    Value::Int(n) => Ok(u64::try_from(n).unwrap_or(0)),
                    _ => Ok(0),
                }
            }
        }
    }
}

fn json_leaf_to_redis_str(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Build the strictly safe `SCAN` Redis command with clamped `COUNT` (never `KEYS *`).
pub fn build_safe_scan_command(cursor: u64, pattern: Option<&str>, count: u32) -> Cmd {
    let clamped = count.clamp(1, MAX_SCAN_COUNT);
    let mut cmd = redis::cmd("SCAN");
    cmd.arg(cursor);
    if let Some(pat) = pattern.map(str::trim).filter(|p| !p.is_empty()) {
        cmd.arg("MATCH").arg(pat);
    }
    cmd.arg("COUNT").arg(clamped);
    cmd
}

/// Virtual key namespace tree node constructed from flat Redis/Valkey keys using a delimiter (default `:`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefixTreeNode {
    pub segment: String,
    pub full_prefix: String,
    pub is_leaf_key: bool,
    pub key_count: usize,
    pub children: Vec<PrefixTreeNode>,
}

/// Construct a deterministic virtual hierarchy from flat keys using `delimiter` (default `":"`).
pub fn build_prefix_tree(keys: &[String], delimiter: &str) -> Vec<PrefixTreeNode> {
    let delim = if delimiter.is_empty() { ":" } else { delimiter };

    #[derive(Default)]
    struct BuilderNode {
        full_prefix: String,
        is_leaf: bool,
        key_count: usize,
        children: BTreeMap<String, BuilderNode>,
    }

    impl BuilderNode {
        fn into_node(self, segment: String) -> PrefixTreeNode {
            let children = self
                .children
                .into_iter()
                .map(|(seg, child)| child.into_node(seg))
                .collect();
            PrefixTreeNode {
                segment,
                full_prefix: self.full_prefix,
                is_leaf_key: self.is_leaf,
                key_count: self.key_count,
                children,
            }
        }
    }

    let mut root = BuilderNode::default();

    for key in keys {
        let parts: Vec<&str> = key.split(delim).collect();
        let mut curr = &mut root;
        let mut prefix_acc = String::new();

        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                prefix_acc.push_str(delim);
            }
            prefix_acc.push_str(part);

            let entry = curr
                .children
                .entry((*part).to_string())
                .or_insert_with(|| BuilderNode {
                    full_prefix: prefix_acc.clone(),
                    is_leaf: false,
                    key_count: 0,
                    children: BTreeMap::new(),
                });
            entry.key_count += 1;
            if idx + 1 == parts.len() {
                entry.is_leaf = true;
            }
            curr = entry;
        }
    }

    root.children
        .into_iter()
        .map(|(seg, child)| child.into_node(seg))
        .collect()
}

/// Format a Redis `ZRANGE ... WITHSCORES` reply (RESP2 flat pairs or RESP3 pair arrays)
/// into structured JSON `[{"member": ..., "score": ...}]` without double-escaping.
pub fn format_zset_value_json(val: &Value) -> CairnResult<String> {
    let mut entries = Vec::new();
    let score_to_json = |v: &Value| -> serde_json::Value {
        match v {
            Value::Double(f) if f.is_finite() => serde_json::json!(f),
            Value::Int(i) => serde_json::json!(i),
            other => {
                let s = value_to_string(other);
                match s.parse::<f64>() {
                    Ok(f) if f.is_finite() => serde_json::json!(f),
                    _ => serde_json::Value::String(s),
                }
            }
        }
    };

    if let Value::Array(items) = val {
        let is_nested_pairs = items
            .first()
            .is_some_and(|first| matches!(first, Value::Array(pair) if pair.len() == 2));
        if is_nested_pairs {
            for item in items {
                let Value::Array(pair) = item else {
                    continue;
                };
                if pair.len() != 2 {
                    continue;
                }
                let mut obj = serde_json::Map::new();
                obj.insert(
                    "member".to_string(),
                    serde_json::Value::String(value_to_string(&pair[0])),
                );
                obj.insert("score".to_string(), score_to_json(&pair[1]));
                entries.push(serde_json::Value::Object(obj));
            }
        } else {
            for pair in items.chunks(2) {
                if let [member, score] = pair {
                    let mut obj = serde_json::Map::new();
                    obj.insert(
                        "member".to_string(),
                        serde_json::Value::String(value_to_string(member)),
                    );
                    obj.insert("score".to_string(), score_to_json(score));
                    entries.push(serde_json::Value::Object(obj));
                }
            }
        }
    }

    Ok(serde_json::Value::Array(entries).to_string())
}

/// Format a Redis `XRANGE` reply into structured JSON `[{"id": ..., "fields": {...}}]`
/// without double-escaping nested arrays.
pub fn format_stream_value_json(val: &Value) -> CairnResult<String> {
    let mut entries = Vec::new();
    if let Value::Array(items) = val {
        for item in items {
            let Value::Array(parts) = item else {
                continue;
            };
            if parts.len() < 2 {
                continue;
            }
            let id = value_to_string(&parts[0]);
            let mut fields = serde_json::Map::new();
            match &parts[1] {
                Value::Array(kv_flat) => {
                    for pair in kv_flat.chunks(2) {
                        if let [k, v] = pair {
                            fields.insert(
                                value_to_string(k),
                                serde_json::Value::String(value_to_string(v)),
                            );
                        }
                    }
                }
                Value::Map(pairs) => {
                    for (k, v) in pairs {
                        fields.insert(
                            value_to_string(k),
                            serde_json::Value::String(value_to_string(v)),
                        );
                    }
                }
                _ => {}
            }
            let mut entry_obj = serde_json::Map::new();
            entry_obj.insert("id".to_string(), serde_json::Value::String(id));
            entry_obj.insert("fields".to_string(), serde_json::Value::Object(fields));
            entries.push(serde_json::Value::Object(entry_obj));
        }
    }
    Ok(serde_json::Value::Array(entries).to_string())
}

fn value_to_json(v: &Value) -> serde_json::Value {
    match v {
        Value::Nil => serde_json::Value::Null,
        Value::Int(i) => serde_json::json!(i),
        Value::Double(f) if f.is_finite() => serde_json::json!(f),
        Value::Double(f) => serde_json::Value::String(f.to_string()),
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::SimpleString(s) => serde_json::Value::String(s.clone()),
        Value::Okay => serde_json::Value::String("OK".to_string()),
        Value::BulkString(bytes) => {
            serde_json::Value::String(String::from_utf8_lossy(bytes).into_owned())
        }
        Value::Array(items) | Value::Set(items) => {
            serde_json::Value::Array(items.iter().map(value_to_json).collect())
        }
        Value::Map(pairs) => {
            let mut obj = serde_json::Map::new();
            for (k, val) in pairs {
                obj.insert(value_to_string(k), value_to_json(val));
            }
            serde_json::Value::Object(obj)
        }
        other => serde_json::Value::String(format!("{other:?}")),
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Nil => "(nil)".to_string(),
        Value::Int(i) => i.to_string(),
        Value::Double(f) => f.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::SimpleString(s) => s.clone(),
        Value::Okay => "OK".to_string(),
        Value::BulkString(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Value::Array(_) | Value::Set(_) | Value::Map(_) => value_to_json(v).to_string(),
        other => format!("{other:?}"),
    }
}

fn parse_kv_type(raw: &str) -> KvValueType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "string" => KvValueType::String,
        "hash" => KvValueType::Hash,
        "list" => KvValueType::List,
        "set" => KvValueType::Set,
        "zset" => KvValueType::ZSet,
        "stream" => KvValueType::Stream,
        _ => KvValueType::Unknown,
    }
}

fn parse_scan_reply(value: Value) -> CairnResult<(u64, Vec<String>)> {
    let Value::Array(mut parts) = value else {
        return Err(CairnError::protocol("unexpected non-array SCAN reply"));
    };
    if parts.len() != 2 {
        return Err(CairnError::protocol(
            "SCAN reply must contain [cursor, keys]",
        ));
    }
    let keys_val = parts.pop().unwrap_or(Value::Nil);
    let cursor_val = parts.pop().unwrap_or(Value::Nil);

    let cursor_str = value_to_string(&cursor_val);
    let next_cursor = cursor_str
        .parse::<u64>()
        .map_err(|_| CairnError::protocol(format!("invalid SCAN cursor `{cursor_str}`")))?;

    let mut keys = Vec::new();
    if let Value::Array(items) = keys_val {
        for item in items {
            keys.push(value_to_string(&item));
        }
    }
    Ok((next_cursor, keys))
}

pub fn map_redis_error(err: redis::RedisError) -> CairnError {
    if err.is_io_error() || err.is_connection_dropped() || err.is_connection_refusal() {
        return CairnError::network(err.to_string());
    }
    let msg = err.to_string();
    if msg.contains("NOAUTH") || msg.contains("WRONGPASS") {
        return CairnError::auth_failed(msg);
    }
    if msg.contains("READONLY") {
        return CairnError::read_only_violation(msg);
    }
    CairnError::protocol(msg)
}

#[async_trait]
impl DataSourceDriver for RedisDriver {
    fn engine_id(&self) -> EngineId {
        self.engine
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        self.guarded(ctx, self.ping_inner()).await
    }

    async fn disconnect(&self) -> CairnResult<()> {
        self.disconnected.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.conn.write() {
            // Drop the multiplexed / cluster connection handle so sockets close promptly.
            guard.take();
        }
        if let Ok(mut guard) = self.cluster_cursor_tokens.lock() {
            guard.clear();
        }
        Ok(())
    }

    fn key_value(&self) -> Option<&dyn KeyValueDriver> {
        Some(self)
    }
}

#[async_trait]
impl KeyValueDriver for RedisDriver {
    async fn topology_info(&self, ctx: &ExecutionContext) -> CairnResult<KvTopology> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let _ = self.handle()?;
        Ok(self.topology)
    }

    async fn scan_keys(
        &self,
        ctx: &ExecutionContext,
        cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage> {
        self.guarded(ctx, self.scan_keys_inner(cursor, pattern, count))
            .await
    }

    async fn scan_keys_with_token(
        &self,
        ctx: &ExecutionContext,
        cursor_token: Option<&str>,
        pattern: Option<&str>,
        count: u32,
        _delimiter: &str,
    ) -> CairnResult<KvScanPage> {
        self.guarded(
            ctx,
            self.scan_keys_with_token_inner(cursor_token, pattern, count),
        )
        .await
    }

    async fn get_value(&self, ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry> {
        self.guarded(ctx, self.get_value_inner(key)).await
    }

    async fn execute_command(
        &self,
        ctx: &ExecutionContext,
        command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        self.guarded(ctx, self.execute_command_inner(ctx, command))
            .await
    }

    async fn set_value(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        value_type: KvValueType,
        value_json: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<()> {
        self.guarded(
            ctx,
            self.set_value_impl(ctx, key, value_type, value_json, ttl_seconds),
        )
        .await
    }

    async fn update_ttl(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<bool> {
        self.guarded(ctx, self.update_ttl_impl(ctx, key, ttl_seconds))
            .await
    }

    async fn delete_keys(&self, ctx: &ExecutionContext, keys: &[String]) -> CairnResult<u64> {
        self.guarded(ctx, self.delete_keys_impl(ctx, keys)).await
    }

    async fn select_database(&self, ctx: &ExecutionContext, db_index: u8) -> CairnResult<()> {
        self.guarded(ctx, self.select_database_impl(ctx, db_index))
            .await
    }

    async fn list_clients(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        self.guarded(ctx, self.list_clients_impl(ctx)).await
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        self.guarded(ctx, self.server_metrics_impl(ctx)).await
    }
}

impl RedisDriver {
    async fn ping_inner(&self) -> CairnResult<HealthStatus> {
        let started = Instant::now();
        let mut conn = self.handle()?;
        let pong = conn.query_value(&redis::cmd("PING")).await?;
        let reply_str = value_to_string(&pong);

        Ok(HealthStatus {
            ok: reply_str.eq_ignore_ascii_case("PONG") || reply_str.eq_ignore_ascii_case("OK"),
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("{:?} ({:?})", self.engine, self.topology)),
            detail: Some(if self.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn scan_keys_inner(
        &self,
        cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage> {
        match self.handle()? {
            RedisConnHandle::Cluster(_) => {
                let (node_idx, raw_cursor) = self.resolve_cluster_cursor_u64(cursor)?;
                let (next_pos, raw_keys) = self
                    .scan_cluster_node(node_idx, raw_cursor, pattern, count)
                    .await?;
                let (next_cursor, next_cursor_token) = match next_pos {
                    Some((ni, nc)) => (
                        self.encode_next_cluster_cursor_u64(ni, nc),
                        Some(encode_cluster_cursor(ni, nc)),
                    ),
                    None => (0, None),
                };
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage {
                    next_cursor,
                    next_cursor_token,
                    keys,
                })
            }
            RedisConnHandle::Standalone(mut conn) => {
                let cmd = build_safe_scan_command(cursor, pattern, count);
                let reply = cmd
                    .query_async::<Value>(&mut conn)
                    .await
                    .map_err(map_redis_error)?;
                let (next_cursor, raw_keys) = parse_scan_reply(reply)?;
                let next_cursor_token = (next_cursor != 0).then(|| next_cursor.to_string());
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage {
                    next_cursor,
                    next_cursor_token,
                    keys,
                })
            }
        }
    }

    async fn scan_keys_with_token_inner(
        &self,
        cursor_token: Option<&str>,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage> {
        let token_str = cursor_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("0");
        let (node_idx, raw_cursor) = decode_cluster_cursor(token_str)?;

        match self.handle()? {
            RedisConnHandle::Cluster(_) => {
                let (next_pos, raw_keys) = self
                    .scan_cluster_node(node_idx, raw_cursor, pattern, count)
                    .await?;
                let (next_cursor, next_cursor_token) = match next_pos {
                    Some((ni, nc)) => (
                        self.encode_next_cluster_cursor_u64(ni, nc),
                        Some(encode_cluster_cursor(ni, nc)),
                    ),
                    None => (0, None),
                };
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage {
                    next_cursor,
                    next_cursor_token,
                    keys,
                })
            }
            RedisConnHandle::Standalone(mut conn) => {
                let cmd = build_safe_scan_command(raw_cursor, pattern, count);
                let reply = cmd
                    .query_async::<Value>(&mut conn)
                    .await
                    .map_err(map_redis_error)?;
                let (next_cursor, raw_keys) = parse_scan_reply(reply)?;
                let next_cursor_token = (next_cursor != 0).then(|| next_cursor.to_string());
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage {
                    next_cursor,
                    next_cursor_token,
                    keys,
                })
            }
        }
    }

    async fn get_value_inner(&self, key: &str) -> CairnResult<KvValueEntry> {
        let mut conn = self.handle()?;

        let type_val = conn.query_value(redis::cmd("TYPE").arg(key)).await?;
        let value_type = parse_kv_type(&value_to_string(&type_val));

        let ttl_val = conn.query_value(redis::cmd("TTL").arg(key)).await?;
        let ttl_seconds = match ttl_val {
            Value::Int(secs) if secs >= 0 => Some(secs),
            _ => None,
        };

        let (payload_json, total_count, truncated) = match value_type {
            KvValueType::String => {
                let raw = conn.query_value(redis::cmd("GET").arg(key)).await?;
                let json = match raw {
                    Value::Nil => "null".to_string(),
                    other => serde_json::to_string(&value_to_string(&other))?,
                };
                (json, None, false)
            }
            KvValueType::Hash => {
                let total_count = Self::fetch_cardinality(&mut conn, "HLEN", key).await;
                let raw = conn
                    .query_value(
                        redis::cmd("HSCAN")
                            .arg(key)
                            .arg(0u64)
                            .arg("COUNT")
                            .arg(MAX_COLLECTION_ITEMS),
                    )
                    .await?;
                let (next_cur, flat) = parse_scan_reply(raw)?;
                let mut map = serde_json::Map::new();
                for pair in flat.chunks(2) {
                    if let [field, val] = pair {
                        map.insert(field.clone(), serde_json::Value::String(val.clone()));
                    }
                }
                let fetched = map.len() as u64;
                let truncated = next_cur != 0 || total_count.is_some_and(|total| fetched < total);
                (
                    serde_json::Value::Object(map).to_string(),
                    total_count,
                    truncated,
                )
            }
            KvValueType::List => {
                let total_count = Self::fetch_cardinality(&mut conn, "LLEN", key).await;
                let raw = conn
                    .query_value(
                        redis::cmd("LRANGE")
                            .arg(key)
                            .arg(0isize)
                            .arg(MAX_COLLECTION_ITEMS - 1),
                    )
                    .await?;
                let fetched = match &raw {
                    Value::Array(items) => items.len() as u64,
                    _ => 0,
                };
                let truncated = total_count.is_some_and(|total| fetched < total);
                (value_to_json(&raw).to_string(), total_count, truncated)
            }
            KvValueType::Set => {
                let total_count = Self::fetch_cardinality(&mut conn, "SCARD", key).await;
                let raw = conn
                    .query_value(
                        redis::cmd("SSCAN")
                            .arg(key)
                            .arg(0u64)
                            .arg("COUNT")
                            .arg(MAX_COLLECTION_ITEMS),
                    )
                    .await?;
                let (next_cur, members) = parse_scan_reply(raw)?;
                let fetched = members.len() as u64;
                let truncated = next_cur != 0 || total_count.is_some_and(|total| fetched < total);
                (serde_json::to_string(&members)?, total_count, truncated)
            }
            KvValueType::ZSet => {
                let total_count = Self::fetch_cardinality(&mut conn, "ZCARD", key).await;
                let raw = conn
                    .query_value(
                        redis::cmd("ZRANGE")
                            .arg(key)
                            .arg(0isize)
                            .arg(MAX_COLLECTION_ITEMS - 1)
                            .arg("WITHSCORES"),
                    )
                    .await?;
                let json = format_zset_value_json(&raw)?;
                let fetched = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|v| v.as_array().map(|a| a.len() as u64))
                    .unwrap_or(0);
                let truncated = total_count.is_some_and(|total| fetched < total);
                (json, total_count, truncated)
            }
            KvValueType::Stream => {
                let total_count = Self::fetch_cardinality(&mut conn, "XLEN", key).await;
                let raw = conn
                    .query_value(
                        redis::cmd("XRANGE")
                            .arg(key)
                            .arg("-")
                            .arg("+")
                            .arg("COUNT")
                            .arg(MAX_COLLECTION_ITEMS),
                    )
                    .await?;
                let json = format_stream_value_json(&raw)?;
                let fetched = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|v| v.as_array().map(|a| a.len() as u64))
                    .unwrap_or(0);
                let truncated = total_count.is_some_and(|total| fetched < total);
                (json, total_count, truncated)
            }
            KvValueType::Unknown => ("null".to_string(), None, false),
        };

        Ok(KvValueEntry {
            key: key.to_string(),
            value_type,
            ttl_seconds,
            payload_json,
            total_count,
            truncated,
        })
    }

    async fn execute_command_inner(
        &self,
        ctx: &ExecutionContext,
        command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        let mut effective_ctx = ctx.clone();
        effective_ctx.read_only = effective_ctx.read_only || self.read_only;

        let decision = self
            .policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: effective_ctx,
                engine: self.engine,
                command: command.to_vec(),
            })
            .await?;

        match decision {
            PolicyDecision::Allow => {}
            PolicyDecision::Deny { reason } => {
                return Err(if self.read_only || ctx.read_only {
                    CairnError::read_only_violation(reason)
                } else {
                    CairnError::policy_denied(reason)
                });
            }
            PolicyDecision::RequireConfirmation { reason } => {
                return Err(CairnError::confirmation_required(reason));
            }
        }

        let Some(cmd_name) = command.first() else {
            return Err(CairnError::invalid_input("empty Redis/Valkey command"));
        };
        let mut cmd = redis::cmd(cmd_name);
        for arg in command.iter().skip(1) {
            cmd.arg(arg);
        }

        let started = Instant::now();
        let mut conn = self.handle()?;
        let reply = conn.query_value(&cmd).await?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(KvCommandOutcome {
            reply_text: value_to_string(&reply),
            elapsed_ms,
        })
    }
}

/// Convert a parsed Redis / Valkey `INFO` response into a structured `ServerMetricsSnapshot`.
pub fn build_redis_metrics_snapshot(
    engine: EngineId,
    topology: KvTopology,
    selected_db: u8,
    info: &ParsedRedisInfo,
) -> ServerMetricsSnapshot {
    let mut metrics = Vec::new();
    let get = |k: &str| info.fields.get(k).cloned();

    if let Some(mem) = get("used_memory_human") {
        metrics.push(ServerMetricItem {
            key: "used_memory_human".to_string(),
            label: "Used Memory".to_string(),
            value: mem,
            unit: None,
            category: "memory".to_string(),
        });
    } else if let Some(mem_bytes) = get("used_memory").and_then(|s| s.parse::<u64>().ok()) {
        metrics.push(ServerMetricItem {
            key: "used_memory_mb".to_string(),
            label: "Used Memory".to_string(),
            value: format!("{:.2}", (mem_bytes as f64) / (1024.0 * 1024.0)),
            unit: Some("MiB".to_string()),
            category: "memory".to_string(),
        });
    }
    if let Some(peak) = get("used_memory_peak_human") {
        metrics.push(ServerMetricItem {
            key: "used_memory_peak_human".to_string(),
            label: "Peak Memory".to_string(),
            value: peak,
            unit: None,
            category: "memory".to_string(),
        });
    }
    if let Some(frag) = get("mem_fragmentation_ratio") {
        metrics.push(ServerMetricItem {
            key: "mem_fragmentation_ratio".to_string(),
            label: "Fragmentation Ratio".to_string(),
            value: frag,
            unit: Some("x".to_string()),
            category: "memory".to_string(),
        });
    }
    if let Some(ops) = get("instantaneous_ops_per_sec") {
        metrics.push(ServerMetricItem {
            key: "instantaneous_ops_per_sec".to_string(),
            label: "Ops / Sec".to_string(),
            value: ops,
            unit: Some("ops/s".to_string()),
            category: "throughput".to_string(),
        });
    }
    if let Some(total_cmds) = get("total_commands_processed") {
        metrics.push(ServerMetricItem {
            key: "total_commands_processed".to_string(),
            label: "Commands Processed".to_string(),
            value: total_cmds,
            unit: None,
            category: "throughput".to_string(),
        });
    }
    if let (Some(hits), Some(misses)) = (
        get("keyspace_hits").and_then(|s| s.parse::<u64>().ok()),
        get("keyspace_misses").and_then(|s| s.parse::<u64>().ok()),
    ) {
        let total = hits.saturating_add(misses);
        let pct = if total > 0 {
            (hits as f64 / total as f64) * 100.0
        } else {
            100.0
        };
        metrics.push(ServerMetricItem {
            key: "cache_hit_ratio".to_string(),
            label: "Cache Hit Ratio".to_string(),
            value: format!("{pct:.2}"),
            unit: Some("%".to_string()),
            category: "cache".to_string(),
        });
    }
    if let Some(clients) = get("connected_clients") {
        metrics.push(ServerMetricItem {
            key: "connected_clients".to_string(),
            label: "Connected Clients".to_string(),
            value: clients,
            unit: None,
            category: "connections".to_string(),
        });
    }
    if let Some(uptime) = get("uptime_in_seconds") {
        metrics.push(ServerMetricItem {
            key: "uptime_in_seconds".to_string(),
            label: "Uptime".to_string(),
            value: uptime,
            unit: Some("s".to_string()),
            category: "server".to_string(),
        });
    }
    if let Some(role) = get("role") {
        metrics.push(ServerMetricItem {
            key: "role".to_string(),
            label: "Role".to_string(),
            value: role,
            unit: None,
            category: "replication".to_string(),
        });
    }

    let mut total_keys = 0u64;
    for (db_name, &(keys, expires)) in &info.keyspace_dbs {
        total_keys = total_keys.saturating_add(keys);
        metrics.push(ServerMetricItem {
            key: format!("keyspace_{db_name}"),
            label: format!("Keyspace {db_name}"),
            value: format!("{keys} keys ({expires} expiring)"),
            unit: None,
            category: "keyspace".to_string(),
        });
    }

    let version = get("valkey_version")
        .or_else(|| get("redis_version"))
        .unwrap_or_else(|| "unknown".to_string());
    let summary =
        format!("{engine:?} {version} ({topology:?}, db{selected_db}, {total_keys} keys)");

    ServerMetricsSnapshot {
        engine,
        summary,
        metrics,
        collected_at_ms: now_epoch_ms(),
    }
}
