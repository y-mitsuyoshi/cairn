//! Redis / Valkey driver (`redis >= 1.7`, Pure Rust `rustls`, Standalone / Cluster / Sentinel)
//! implementing `DataSourceDriver` and `KeyValueDriver`.
//!
//! Structural safety guarantees:
//! - Key browsing ALWAYS uses cursor-based `SCAN` with bounded `COUNT` (`1..=1000`).
//! - The driver NEVER generates or auto-executes `KEYS *` under any code path.
//! - Collection inspection uses bounded commands (`HSCAN`, `LRANGE`, `SSCAN`, `ZRANGE`, `XRANGE`).
//! - Interactive CLI commands pass through `DefaultSafetyPolicy` / `PreExecutionPolicy`.

use std::collections::BTreeMap;
use std::time::Instant;

use async_trait::async_trait;
use cairn_core::{
    CairnError, CairnResult, DataSourceDriver, DefaultSafetyPolicy, EngineId, ExecutionContext,
    ExecutionIntent, HealthStatus, KeyValueDriver, KvCommandOutcome, KvKeySummary, KvScanPage,
    KvTopology, KvValueEntry, KvValueType, Paradigm, PolicyDecision, PreExecutionPolicy,
};
use redis::aio::MultiplexedConnection;
use redis::cluster::ClusterClient;
use redis::cluster_async::ClusterConnection;
use redis::sentinel::{SentinelClient, SentinelNodeConnectionInfo};
use redis::{Cmd, Value};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::KeyValue];

/// Hard upper bound on `SCAN ... COUNT` to prevent blocking production Redis/Valkey event loops.
pub const MAX_SCAN_COUNT: u32 = 1_000;

/// Maximum number of items fetched per collection inspection call (`LRANGE`/`ZRANGE`/`HSCAN`/`SSCAN`).
pub const MAX_COLLECTION_ITEMS: isize = 200;

/// Redis / Valkey deployment topology configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// Connection configuration for Redis / Valkey.
#[derive(Debug, Clone)]
pub struct RedisConnectOptions {
    pub engine: EngineId,
    pub topology: RedisTopologyConfig,
    pub read_only: bool,
}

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

/// Pure-Rust async Redis / Valkey driver supporting Standalone, Cluster, and Sentinel.
pub struct RedisDriver {
    engine: EngineId,
    topology: KvTopology,
    conn: Mutex<RedisConnHandle>,
    read_only: bool,
    policy: DefaultSafetyPolicy,
}

impl RedisDriver {
    pub async fn connect(opts: RedisConnectOptions) -> CairnResult<Self> {
        let engine = match opts.engine {
            EngineId::Valkey => EngineId::Valkey,
            _ => EngineId::Redis,
        };

        let (topology, handle) = match opts.topology {
            RedisTopologyConfig::Standalone { url } => {
                let client = redis::Client::open(url).map_err(map_redis_error)?;
                let conn = client
                    .get_multiplexed_async_connection()
                    .await
                    .map_err(map_redis_error)?;
                (KvTopology::Standalone, RedisConnHandle::Standalone(conn))
            }
            RedisTopologyConfig::Cluster { nodes } => {
                let client = ClusterClient::new(nodes).map_err(map_redis_error)?;
                let conn = client
                    .get_async_connection()
                    .await
                    .map_err(map_redis_error)?;
                (KvTopology::Cluster, RedisConnHandle::Cluster(conn))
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

                let mut sentinel_client = SentinelClient::build(
                    sentinels,
                    service_name,
                    Some(node_info),
                    if opts.read_only {
                        redis::sentinel::SentinelServerType::Replica
                    } else {
                        redis::sentinel::SentinelServerType::Master
                    },
                )
                .map_err(map_redis_error)?;
                let conn = sentinel_client
                    .get_async_connection()
                    .await
                    .map_err(map_redis_error)?;
                (KvTopology::Sentinel, RedisConnHandle::Standalone(conn))
            }
        };

        Ok(Self {
            engine,
            topology,
            conn: Mutex::new(handle),
            read_only: opts.read_only,
            policy: DefaultSafetyPolicy::new(),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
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

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Nil => "(nil)".to_string(),
        Value::Int(i) => i.to_string(),
        Value::Double(f) => f.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::SimpleString(s) => s.clone(),
        Value::Okay => "OK".to_string(),
        Value::BulkString(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Value::Array(items) | Value::Set(items) => {
            let rendered: Vec<String> = items.iter().map(value_to_string).collect();
            serde_json::to_string(&rendered).unwrap_or_else(|_| "[]".to_string())
        }
        Value::Map(pairs) => {
            let mut obj = serde_json::Map::new();
            for (k, val) in pairs {
                obj.insert(
                    value_to_string(k),
                    serde_json::Value::String(value_to_string(val)),
                );
            }
            serde_json::Value::Object(obj).to_string()
        }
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
        let mut conn = self.conn.lock().await;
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
        let cmd = build_safe_scan_command(cursor, pattern, count);
        let mut conn = self.conn.lock().await;
        let reply = conn.query_value(&cmd).await?;
        let (next_cursor, raw_keys) = parse_scan_reply(reply)?;

        let keys = raw_keys
            .into_iter()
            .map(|key| KvKeySummary {
                key,
                value_type: None,
                ttl_seconds: None,
            })
            .collect();

        Ok(KvScanPage { next_cursor, keys })
    }

    async fn get_value(&self, ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let mut conn = self.conn.lock().await;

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
                let text = value_to_string(&raw);
                serde_json::to_string(&text)?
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
                value_to_string(&raw)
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
                value_to_string(&raw)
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
                value_to_string(&raw)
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
        let mut conn = self.conn.lock().await;
        let reply = conn.query_value(&cmd).await?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(KvCommandOutcome {
            reply_text: value_to_string(&reply),
            elapsed_ms,
        })
    }
}
