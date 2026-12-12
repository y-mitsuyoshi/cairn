//! Built-in pure-Rust NoSQL drivers for `cairn`:
//! - MongoDB (`DocumentDriver`, `mongodb >= 3.10.2`, `maxTimeMS` / `killOp` cancellation, Extended JSON -> NDJSON spill)
//! - Redis / Valkey (`KeyValueDriver`, `redis >= 1.7`, Standalone / Cluster / Sentinel, `SCAN` enforced, `KEYS *` structurally forbidden)

use std::sync::Once;

pub mod mongo;
pub mod redis_kv;

static RUSTLS_PROVIDER_INIT: Once = Once::new();

/// Install the pure-Rust `ring` `CryptoProvider` as process default once so unified
/// `ring` + `aws_lc_rs` features on `rustls 0.23` never panic at runtime.
pub fn ensure_rustls_ring_provider() {
    RUSTLS_PROVIDER_INIT.call_once(|| {
        #[allow(deprecated)]
        {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

pub use mongo::{
    build_current_op_command, build_kill_op_command, build_kill_op_command_bson,
    build_mongo_client_options, build_operation_comment, contains_write_aggregation_stage,
    document_to_extended_json, extract_op_id, parse_extended_json_array,
    parse_extended_json_document, parse_mongo_kill_op_id, MongoConnectOptions, MongoDriver,
    DEFAULT_MONGO_MAX_TIME_MS,
};
pub use redis_kv::{
    build_prefix_tree, build_redis_metrics_snapshot, build_safe_scan_command,
    decode_cluster_cursor, encode_cluster_cursor, format_stream_value_json, format_zset_value_json,
    pack_cluster_cursor_u64, parse_redis_client_list, parse_redis_info, unpack_cluster_cursor_u64,
    validate_kv_write_payload, ParsedRedisClient, ParsedRedisInfo, PrefixTreeNode,
    RedisConnectOptions, RedisDriver, RedisTopologyConfig, ValidatedKvWrite, MAX_SCAN_COUNT,
};
