//! Built-in pure-Rust NoSQL drivers for `cairn`:
//! - MongoDB (`DocumentDriver`, `mongodb >= 3.10.2`, `maxTimeMS` / `killOp`, Extended JSON -> NDJSON spill)
//! - Elasticsearch / OpenSearch (`DocumentDriver`, `cairn-core::http_client`, Query DSL, `_bulk`, `X-Opaque-Id` cancel)
//! - Amazon DynamoDB (`DocumentDriver`, pure-Rust AWS SigV4, `Query`/`Scan` + AttributeValue codec, 25-item `BatchWriteItem`)
//! - Apache CouchDB (`DocumentDriver`, REST + Mango bookmark paging, `HEAD` ETag `_rev` resolution, `_bulk_docs`)
//! - Redis / Valkey (`KeyValueDriver`, Standalone / Cluster / Sentinel, `SCAN` enforced, `KEYS *` forbidden)
//! - Memcached (`KeyValueDriver`, pure-Rust TCP/TLS ASCII protocol, `lru_crawler metadump` + `cachedump` fallback)

pub mod couchdb;
pub mod dynamodb;
pub mod elasticsearch;
pub mod http_util;
pub mod memcached;
pub mod mongo;
pub mod redis_kv;

/// Install the pure-Rust `ring` `CryptoProvider` as process default once so unified
/// `ring` + `aws_lc_rs` features on `rustls 0.23` never panic at runtime.
pub fn ensure_rustls_ring_provider() {
    cairn_core::tls::ensure_rustls_ring_provider();
}

pub use couchdb::{
    build_couchdb_mango_body, build_couchdb_metrics_snapshot, encode_couchdb_doc_id_path,
    extract_couchdb_id_and_rev, is_empty_couchdb_filter, parse_couchdb_active_tasks,
    parse_couchdb_dbs_info, parse_couchdb_etag_rev, validate_couchdb_db_name,
    validate_couchdb_doc_id, CouchDbAuth, CouchDbConnectOptions, CouchDbDriver,
    DEFAULT_COUCHDB_PAGE_SIZE,
};
pub use dynamodb::{
    build_dynamodb_find_request, build_dynamodb_key_map, decode_attribute_value,
    decode_dynamodb_item, encode_attribute_value, encode_dynamodb_item, is_typed_attribute_value,
    is_typed_dynamodb_item, is_valid_dynamodb_number_str, parse_and_encode_dynamodb_item,
    DynamoDbConnectOptions, DynamoDbDriver, DynamoFindRequest, DynamoKeyAttr,
};
pub use elasticsearch::{
    build_es_aggregate_body, build_es_bulk_ndjson, build_es_metrics_snapshot, build_es_search_body,
    extract_es_doc_id_from_filter, extract_es_search_hits, find_es_task_id_by_opaque_id,
    find_es_task_ids_by_opaque_id, parse_cat_indices, parse_es_document_body, parse_es_root_info,
    parse_es_tasks, validate_es_doc_id, validate_es_index, validate_es_task_id, ElasticsearchAuth,
    ElasticsearchConnectOptions, ElasticsearchDriver, EsClusterInfo, DEFAULT_ES_SEARCH_SIZE,
    MAX_ES_RESULT_WINDOW, MAX_ES_SEARCH_SIZE,
};
pub use http_util::{
    error_body_preview, truncate_utf8_preview, upgrade_to_https_if_requested,
    url_has_explicit_port, MAX_ERROR_BODY_PREVIEW_BYTES,
};
pub use memcached::{
    build_memcached_metrics_snapshot, encode_memcached_exptime, glob_matches,
    is_memcached_read_only_command, parse_cachedump_line, parse_memcached_stats,
    parse_metadump_line, parse_stats_items_slab_ids, percent_decode_memcached_key,
    validate_memcached_key, validate_memcached_token, MemcachedConnectOptions, MemcachedDriver,
    DEFAULT_MEMCACHED_CONNECT_TIMEOUT_MS, DEFAULT_MEMCACHED_IO_TIMEOUT_MS, DEFAULT_MEMCACHED_PORT,
    MAX_MEMCACHED_KEY_BYTES, MAX_MEMCACHED_SCAN_COUNT,
};
pub use mongo::{
    build_current_op_command, build_kill_op_command, build_kill_op_command_bson,
    build_mongo_client_options, build_operation_comment, contains_write_aggregation_stage,
    document_to_extended_json, effective_mongo_max_time_ms, extract_op_id,
    parse_extended_json_array, parse_extended_json_document, parse_mongo_kill_op_id,
    parse_non_empty_mongo_filter, MongoConnectOptions, MongoDriver,
    DEFAULT_MONGO_CONNECT_TIMEOUT_MS, DEFAULT_MONGO_MAX_TIME_MS,
};
pub use redis_kv::{
    build_prefix_tree, build_redis_metrics_snapshot, build_safe_scan_command,
    build_sentinel_node_connection_info, decode_cluster_cursor, encode_cluster_cursor,
    format_stream_value_json, format_zset_value_json, pack_cluster_cursor_u64,
    parse_redis_client_list, parse_redis_info, sentinel_urls_require_tls,
    unpack_cluster_cursor_u64, validate_kv_write_payload, ParsedRedisClient, ParsedRedisInfo,
    PrefixTreeNode, RedisConnectOptions, RedisDriver, RedisTopologyConfig, ValidatedKvWrite,
    DEFAULT_REDIS_COMMAND_TIMEOUT_MS, DEFAULT_REDIS_CONNECT_TIMEOUT_MS, MAX_SCAN_COUNT,
};
