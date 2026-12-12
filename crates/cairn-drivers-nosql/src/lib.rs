//! Built-in pure-Rust NoSQL drivers for `cairn`:
//! - MongoDB (`DocumentDriver`, `mongodb >= 3.10.2`, `maxTimeMS` / `killOp` cancellation, Extended JSON -> NDJSON spill)
//! - Redis / Valkey (`KeyValueDriver`, `redis >= 1.7`, Standalone / Cluster / Sentinel, `SCAN` enforced, `KEYS *` structurally forbidden)

pub mod mongo;
pub mod redis_kv;

pub use mongo::{
    build_current_op_command, build_kill_op_command, build_operation_comment,
    contains_write_aggregation_stage, document_to_extended_json, parse_extended_json_document,
    MongoConnectOptions, MongoDriver, DEFAULT_MONGO_MAX_TIME_MS,
};
pub use redis_kv::{
    build_prefix_tree, build_safe_scan_command, PrefixTreeNode, RedisConnectOptions, RedisDriver,
    RedisTopologyConfig, MAX_SCAN_COUNT,
};
