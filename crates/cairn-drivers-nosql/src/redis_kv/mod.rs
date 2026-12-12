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

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use cairn_core::{
    CairnError, CairnResult, DataSourceDriver, DefaultSafetyPolicy, EngineId, ExecutionContext,
    ExecutionIntent, HealthStatus, KeyValueDriver, KvCommandOutcome, KvKeySummary, KvScanPage,
    KvTopology, KvValueEntry, KvValueType, Paradigm, PolicyDecision, PreExecutionPolicy, Redactor,
};
use redis::aio::MultiplexedConnection;
use redis::cluster::ClusterClient;
use redis::cluster_async::ClusterConnection;
use redis::cluster_routing::{RoutingInfo, SingleNodeRoutingInfo};
use redis::sentinel::{SentinelClient, SentinelNodeConnectionInfo};
use redis::{Cmd, Value};
use serde::{Deserialize, Serialize};

use crate::ensure_rustls_ring_provider;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::KeyValue];

/// Hard upper bound on `SCAN ... COUNT` to prevent blocking production Redis/Valkey event loops.
pub const MAX_SCAN_COUNT: u32 = 1_000;

/// Maximum number of items fetched per collection inspection call (`LRANGE`/`ZRANGE`/`HSCAN`/`SSCAN`).
pub const MAX_COLLECTION_ITEMS: isize = 200;

/// Maximum number of scanned keys enriched with pipelined `TYPE`/`TTL` per page.
const MAX_ENRICH_KEYS: usize = 100;

/// Maximum raw 48-bit node cursor that fits directly inside a bit-packed `u64` cluster cursor.
const CLUSTER_CURSOR_MASK: u64 = (1u64 << 48) - 1;
const CLUSTER_TOKEN_BIT: u64 = 1u64 << 63;

/// Redis / Valkey deployment topology configuration.
///
/// Implements a custom redacted `Debug` so inline URL credentials and Sentinel passwords never leak.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RedisTopologyConfig {
    Standalone {
        url: String,
    },
    Cluster {
        nodes: Vec<String>,
    },
    Sentinel {
        sentinels: Vec<String>,
        service_name: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(skip_serializing)]
        password: Option<String>,
    },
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
}

impl fmt::Debug for RedisConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisConnectOptions")
            .field("engine", &self.engine)
            .field("topology", &self.topology)
            .field("read_only", &self.read_only)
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

/// Pure-Rust async Redis / Valkey driver supporting Standalone, Cluster, and Sentinel.
pub struct RedisDriver {
    engine: EngineId,
    topology: KvTopology,
    conn: RedisConnHandle,
    cluster_nodes: Vec<(String, u16)>,
    cluster_cursor_tokens: Mutex<HashMap<u64, (usize, u64)>>,
    next_cursor_token: AtomicU64,
    read_only: bool,
    policy: DefaultSafetyPolicy,
}

impl RedisDriver {
    pub async fn connect(opts: RedisConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let engine = match opts.engine {
            EngineId::Valkey => EngineId::Valkey,
            _ => EngineId::Redis,
        };

        let (topology, handle, cluster_nodes) = match opts.topology {
            RedisTopologyConfig::Standalone { url } => {
                let client = redis::Client::open(url).map_err(map_redis_error)?;
                let conn = client
                    .get_multiplexed_async_connection()
                    .await
                    .map_err(map_redis_error)?;
                (
                    KvTopology::Standalone,
                    RedisConnHandle::Standalone(conn),
                    Vec::new(),
                )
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
                (
                    KvTopology::Cluster,
                    RedisConnHandle::Cluster(conn),
                    discovered,
                )
            }
            RedisTopologyConfig::Sentinel {
                sentinels,
                service_name,
                username,
                password,
            } => {
                let mut conn_info = redis::RedisConnectionInfo::default();
                if let Some(user) = username {
                    conn_info = conn_info.set_username(user);
                }
                if let Some(pass) = password {
                    conn_info = conn_info.set_password(pass);
                }
                let node_info =
                    SentinelNodeConnectionInfo::default().set_redis_connection_info(conn_info);

                let conn = if opts.read_only {
                    // Prefer Replica in Read-Only mode, falling back to Master + client-side
                    // Read-Only guard when no replica is provisioned.
                    let replica_attempt = SentinelClient::build(
                        sentinels.clone(),
                        service_name.clone(),
                        Some(node_info.clone()),
                        redis::sentinel::SentinelServerType::Replica,
                    );
                    match replica_attempt {
                        Ok(mut client) => match client.get_async_connection().await {
                            Ok(c) => c,
                            Err(_) => {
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
                        },
                        Err(_) => {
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
                (
                    KvTopology::Sentinel,
                    RedisConnHandle::Standalone(conn),
                    Vec::new(),
                )
            }
        };

        Ok(Self {
            engine,
            topology,
            conn: handle,
            cluster_nodes,
            cluster_cursor_tokens: Mutex::new(HashMap::new()),
            next_cursor_token: AtomicU64::new(1),
            read_only: opts.read_only,
            policy: DefaultSafetyPolicy::new(),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn resolve_cluster_cursor_u64(&self, cursor: u64) -> (usize, u64) {
        if (cursor & CLUSTER_TOKEN_BIT) != 0 {
            return self
                .cluster_cursor_tokens
                .lock()
                .ok()
                .and_then(|guard| guard.get(&cursor).copied())
                .unwrap_or((0, 0));
        }
        unpack_cluster_cursor_u64(cursor)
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
            if guard.len() > 1024 {
                guard.clear();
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

        // Bounded pipelined TYPE/TTL enrichment on Standalone/Sentinel connections (1 round-trip).
        if let RedisConnHandle::Standalone(mut conn) = self.conn.clone() {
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

        summaries
    }

    async fn scan_cluster_node(
        &self,
        node_idx: usize,
        raw_cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<(Option<(usize, u64)>, Vec<String>)> {
        let RedisConnHandle::Cluster(mut cluster_conn) = self.conn.clone() else {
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
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let (node_idx, raw_cursor) = decode_cluster_cursor(cursor)?;

        match self.conn {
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
            RedisConnHandle::Standalone(_) => {
                let cmd = build_safe_scan_command(raw_cursor, pattern, count);
                let mut conn = self.conn.clone();
                let reply = conn.query_value(&cmd).await?;
                let (next_cursor, raw_keys) = parse_scan_reply(reply)?;
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok((next_cursor.to_string(), keys))
            }
        }
    }

    /// Create or update a key's value across String, Hash, List, Set, ZSet, and Stream types.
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

        let mut conn = self.conn.clone();
        match value_type {
            KvValueType::String => {
                let text = match serde_json::from_str::<serde_json::Value>(value_json) {
                    Ok(serde_json::Value::String(s)) => s,
                    _ => value_json.to_string(),
                };
                let mut cmd = redis::cmd("SET");
                cmd.arg(key).arg(text);
                if let Some(ttl) = ttl_seconds.filter(|&s| s > 0) {
                    cmd.arg("EX").arg(ttl);
                }
                let _ = conn.query_value(&cmd).await?;
                return Ok(());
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
                let _ = conn.query_value(redis::cmd("DEL").arg(key)).await?;
                let mut cmd = redis::cmd("HSET");
                cmd.arg(key);
                for (field, val) in map {
                    cmd.arg(field).arg(json_leaf_to_redis_str(&val));
                }
                let _ = conn.query_value(&cmd).await?;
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
                let _ = conn.query_value(redis::cmd("DEL").arg(key)).await?;
                let mut cmd = redis::cmd("RPUSH");
                cmd.arg(key);
                for item in items {
                    cmd.arg(json_leaf_to_redis_str(&item));
                }
                let _ = conn.query_value(&cmd).await?;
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
                let _ = conn.query_value(redis::cmd("DEL").arg(key)).await?;
                let mut cmd = redis::cmd("SADD");
                cmd.arg(key);
                for item in items {
                    cmd.arg(json_leaf_to_redis_str(&item));
                }
                let _ = conn.query_value(&cmd).await?;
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
                let _ = conn.query_value(redis::cmd("DEL").arg(key)).await?;
                let mut cmd = redis::cmd("ZADD");
                cmd.arg(key);
                for item in items {
                    let obj = item.as_object().ok_or_else(|| {
                        CairnError::invalid_input(
                            "each ZSet entry must be a JSON object with `member` and `score`",
                        )
                    })?;
                    let member =
                        obj.get("member")
                            .map(json_leaf_to_redis_str)
                            .ok_or_else(|| {
                                CairnError::invalid_input("ZSet entry missing `member` field")
                            })?;
                    let score = obj
                        .get("score")
                        .map(json_leaf_to_redis_str)
                        .ok_or_else(|| {
                            CairnError::invalid_input("ZSet entry missing `score` field")
                        })?;
                    cmd.arg(score).arg(member);
                }
                let _ = conn.query_value(&cmd).await?;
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
                let mut cmd = redis::cmd("XADD");
                cmd.arg(key).arg("*");
                for (field, val) in map {
                    cmd.arg(field).arg(json_leaf_to_redis_str(&val));
                }
                let _ = conn.query_value(&cmd).await?;
            }
            KvValueType::Unknown => {
                return Err(CairnError::invalid_input(
                    "cannot write Key-Value entry with unknown value_type",
                ));
            }
        }

        if let Some(ttl) = ttl_seconds {
            if ttl > 0 {
                let _ = conn
                    .query_value(redis::cmd("EXPIRE").arg(key).arg(ttl))
                    .await?;
            } else {
                let _ = conn.query_value(redis::cmd("PERSIST").arg(key)).await?;
            }
        }
        Ok(())
    }

    /// Update a key's TTL (`EXPIRE` when `Some(secs >= 0)`, or `PERSIST` when `None` / negative).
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
        let mut conn = self.conn.clone();
        let reply = match ttl_seconds {
            Some(secs) if secs >= 0 => {
                conn.query_value(redis::cmd("EXPIRE").arg(key).arg(secs))
                    .await?
            }
            _ => conn.query_value(redis::cmd("PERSIST").arg(key)).await?,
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

        let mut conn = self.conn.clone();
        match self.conn {
            RedisConnHandle::Cluster(_) => {
                let mut total = 0u64;
                for key in keys {
                    if ctx.cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let reply = conn.query_value(redis::cmd("DEL").arg(key)).await?;
                    if let Value::Int(n) = reply {
                        total = total.saturating_add(u64::try_from(n).unwrap_or(0));
                    }
                }
                Ok(total)
            }
            RedisConnHandle::Standalone(_) => {
                let mut cmd = redis::cmd("DEL");
                for key in keys {
                    cmd.arg(key);
                }
                let reply = conn.query_value(&cmd).await?;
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
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let mut conn = self.conn.clone();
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

    async fn disconnect(&self) -> CairnResult<()> {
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
        Ok(self.topology)
    }

    async fn scan_keys(
        &self,
        ctx: &ExecutionContext,
        cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        match self.conn {
            RedisConnHandle::Cluster(_) => {
                let (node_idx, raw_cursor) = self.resolve_cluster_cursor_u64(cursor);
                let (next_pos, raw_keys) = self
                    .scan_cluster_node(node_idx, raw_cursor, pattern, count)
                    .await?;
                let next_cursor = match next_pos {
                    Some((ni, nc)) => self.encode_next_cluster_cursor_u64(ni, nc),
                    None => 0,
                };
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage { next_cursor, keys })
            }
            RedisConnHandle::Standalone(_) => {
                let cmd = build_safe_scan_command(cursor, pattern, count);
                let mut conn = self.conn.clone();
                let reply = conn.query_value(&cmd).await?;
                let (next_cursor, raw_keys) = parse_scan_reply(reply)?;
                let keys = self.enrich_scanned_keys(raw_keys).await;
                Ok(KvScanPage { next_cursor, keys })
            }
        }
    }

    async fn get_value(&self, ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut conn = self.conn.clone();

        let type_val = conn.query_value(redis::cmd("TYPE").arg(key)).await?;
        let value_type = parse_kv_type(&value_to_string(&type_val));

        let ttl_val = conn.query_value(redis::cmd("TTL").arg(key)).await?;
        let ttl_seconds = match ttl_val {
            Value::Int(secs) if secs >= 0 => Some(secs),
            _ => None,
        };

        let payload_json = match value_type {
            KvValueType::String => {
                let raw = conn.query_value(redis::cmd("GET").arg(key)).await?;
                match raw {
                    Value::Nil => "null".to_string(),
                    other => serde_json::to_string(&value_to_string(&other))?,
                }
            }
            KvValueType::Hash => {
                let raw = conn
                    .query_value(
                        redis::cmd("HSCAN")
                            .arg(key)
                            .arg(0u64)
                            .arg("COUNT")
                            .arg(MAX_COLLECTION_ITEMS),
                    )
                    .await?;
                let (_cur, flat) = parse_scan_reply(raw)?;
                let mut map = serde_json::Map::new();
                for pair in flat.chunks(2) {
                    if let [field, val] = pair {
                        map.insert(field.clone(), serde_json::Value::String(val.clone()));
                    }
                }
                serde_json::Value::Object(map).to_string()
            }
            KvValueType::List => {
                let raw = conn
                    .query_value(
                        redis::cmd("LRANGE")
                            .arg(key)
                            .arg(0isize)
                            .arg(MAX_COLLECTION_ITEMS - 1),
                    )
                    .await?;
                value_to_json(&raw).to_string()
            }
            KvValueType::Set => {
                let raw = conn
                    .query_value(
                        redis::cmd("SSCAN")
                            .arg(key)
                            .arg(0u64)
                            .arg("COUNT")
                            .arg(MAX_COLLECTION_ITEMS),
                    )
                    .await?;
                let (_cur, members) = parse_scan_reply(raw)?;
                serde_json::to_string(&members)?
            }
            KvValueType::ZSet => {
                let raw = conn
                    .query_value(
                        redis::cmd("ZRANGE")
                            .arg(key)
                            .arg(0isize)
                            .arg(MAX_COLLECTION_ITEMS - 1)
                            .arg("WITHSCORES"),
                    )
                    .await?;
                format_zset_value_json(&raw)?
            }
            KvValueType::Stream => {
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
                format_stream_value_json(&raw)?
            }
            KvValueType::Unknown => "null".to_string(),
        };

        Ok(KvValueEntry {
            key: key.to_string(),
            value_type,
            ttl_seconds,
            payload_json,
        })
    }

    async fn execute_command(
        &self,
        ctx: &ExecutionContext,
        command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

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
        let mut conn = self.conn.clone();
        let reply = conn.query_value(&cmd).await?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(KvCommandOutcome {
            reply_text: value_to_string(&reply),
            elapsed_ms,
        })
    }

    async fn set_value(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        value_type: KvValueType,
        value_json: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<()> {
        self.set_value_impl(ctx, key, value_type, value_json, ttl_seconds)
            .await
    }

    async fn update_ttl(
        &self,
        ctx: &ExecutionContext,
        key: &str,
        ttl_seconds: Option<i64>,
    ) -> CairnResult<bool> {
        self.update_ttl_impl(ctx, key, ttl_seconds).await
    }

    async fn delete_keys(&self, ctx: &ExecutionContext, keys: &[String]) -> CairnResult<u64> {
        self.delete_keys_impl(ctx, keys).await
    }
}
