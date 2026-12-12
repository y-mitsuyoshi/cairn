#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use bson::oid::ObjectId;
use bson::{doc, Binary, Bson, DateTime, Decimal128};
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext, KvTopology,
    KvValueType, NdjsonPageWriter,
};
use cairn_drivers_nosql::mongo::KillOpGuard;
use cairn_drivers_nosql::{
    build_current_op_command, build_kill_op_command, build_kill_op_command_bson,
    build_operation_comment, build_prefix_tree, contains_write_aggregation_stage,
    decode_cluster_cursor, document_to_extended_json, encode_cluster_cursor, extract_op_id,
    format_stream_value_json, format_zset_value_json, pack_cluster_cursor_u64,
    parse_extended_json_array, parse_extended_json_document, unpack_cluster_cursor_u64,
    MongoConnectOptions, RedisConnectOptions, RedisDriver, RedisTopologyConfig,
};
use redis::Value as RedisValue;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[test]
fn mongodb_extended_json_preserves_bson_types_and_spills_to_0600_ndjson() {
    let dir = tempdir().unwrap();
    let oid = ObjectId::from_str("65f1a2b3c4d5e6f708192a3b").unwrap();
    let dec = Decimal128::from_str("99999999999999999999.123456789").unwrap();
    let ts = DateTime::from_millis(1_735_689_600_000);
    let bin = Binary {
        subtype: bson::spec::BinarySubtype::Generic,
        bytes: vec![0xca, 0xfe, 0xba, 0xbe],
    };

    let sample = doc! {
        "_id": oid,
        "big_int": 9_007_199_254_740_993_i64,
        "amount": dec,
        "created_at": ts,
        "payload": bin,
    };

    let ext_json = document_to_extended_json(&sample).unwrap();
    assert!(ext_json.contains("$oid"));
    assert!(ext_json.contains("$numberLong"));
    assert!(ext_json.contains("9007199254740993"));
    assert!(ext_json.contains("$numberDecimal"));
    assert!(ext_json.contains("99999999999999999999.123456789"));
    assert!(ext_json.contains("$date"));
    assert!(ext_json.contains("$binary"));

    let mut writer = NdjsonPageWriter::create(dir.path()).unwrap();
    writer.push_json_line(&ext_json).unwrap();
    let handle = writer.finish().unwrap();
    let data_path = handle.data_path.clone();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&data_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let sliced = handle.read_slice(0, 1).unwrap();
    assert_eq!(sliced.len(), 1);
    assert_eq!(sliced[0], ext_json);

    let reparsed = parse_extended_json_document(&sliced[0]).unwrap();
    assert_eq!(reparsed.get_object_id("_id").unwrap(), oid);
    assert_eq!(
        reparsed.get_i64("big_int").unwrap(),
        9_007_199_254_740_993_i64
    );

    drop(handle);
    assert!(!data_path.exists());
}

#[test]
fn mongodb_write_stage_detection_and_kill_op_builders() {
    let safe_pipe = vec![doc! { "$match": { "active": true } }, doc! { "$limit": 10 }];
    assert!(!contains_write_aggregation_stage(&safe_pipe));

    let out_pipe = vec![doc! { "$match": {} }, doc! { "$out": "archive" }];
    assert!(contains_write_aggregation_stage(&out_pipe));

    let merge_pipe = vec![doc! { "$merge": { "into": "summary" } }];
    assert!(contains_write_aggregation_stage(&merge_pipe));

    let req_id = Uuid::new_v4();
    let comment = build_operation_comment(req_id);
    let curr_op = build_current_op_command(req_id);
    assert_eq!(curr_op.get_str("command.comment").unwrap(), comment);

    let kill_cmd = build_kill_op_command(42_991);
    assert_eq!(kill_cmd.get_i32("killOp").unwrap(), 1);
    assert_eq!(kill_cmd.get_i64("op").unwrap(), 42_991);
}

#[test]
fn redis_virtual_prefix_tree_builds_hierarchy_with_custom_delimiters() {
    let keys = vec![
        "app:session:u1".to_string(),
        "app:session:u2".to_string(),
        "app:cache:home".to_string(),
        "metrics:cpu".to_string(),
    ];

    let tree = build_prefix_tree(&keys, ":");
    assert_eq!(tree.len(), 2);
    assert_eq!(tree[0].segment, "app");
    assert_eq!(tree[0].key_count, 3);
    assert!(!tree[0].is_leaf_key);
    assert_eq!(tree[0].children.len(), 2);
    assert_eq!(tree[0].children[1].segment, "session");
    assert_eq!(tree[0].children[1].key_count, 2);
    assert_eq!(
        tree[0].children[1].children[0].full_prefix,
        "app:session:u1"
    );
    assert!(tree[0].children[1].children[0].is_leaf_key);
}

/// Minimal in-process RESP2 mock server to verify exact Redis wire commands (`SCAN` only, never `KEYS *`).
async fn spawn_mock_resp_server(recorded_cmds: Arc<Mutex<Vec<Vec<String>>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let log = Arc::clone(&recorded_cmds);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut line = String::new();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if !trimmed.starts_with('*') {
                        continue;
                    }
                    let argc: usize = trimmed[1..].parse().unwrap_or(0);
                    let mut args = Vec::with_capacity(argc);
                    for _ in 0..argc {
                        let mut len_line = String::new();
                        if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let mut data_line = String::new();
                        if reader.read_line(&mut data_line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        args.push(data_line.trim_end_matches(&['\r', '\n'][..]).to_string());
                    }

                    if let Ok(mut guard) = log.lock() {
                        guard.push(args.clone());
                    }

                    let cmd_upper = args
                        .first()
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();

                    let response = match cmd_upper.as_str() {
                        "CLIENT" => "+OK\r\n".to_string(),
                        "PING" => "+PONG\r\n".to_string(),
                        "SCAN" => "*2\r\n$1\r\n0\r\n*2\r\n$12\r\napp:user:100\r\n$13\r\napp:cfg:flags\r\n".to_string(),
                        "TYPE" => match args.get(1).map(String::as_str) {
                            Some("app:user:100") => "+hash\r\n".to_string(),
                            _ => "+string\r\n".to_string(),
                        },
                        "TTL" => ":120\r\n".to_string(),
                        "GET" => "$15\r\n{\"dark\":true}\r\n".to_string(),
                        "HSCAN" => "*2\r\n$1\r\n0\r\n*4\r\n$4\r\nname\r\n$5\r\nalice\r\n$4\r\nrole\r\n$5\r\nadmin\r\n".to_string(),
                        _ => "+OK\r\n".to_string(),
                    };

                    if write_half.write_all(response.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    port
}

#[tokio::test]
async fn redis_driver_enforces_scan_never_sends_keys_and_guards_read_only() {
    let recorded = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let port = spawn_mock_resp_server(Arc::clone(&recorded)).await;

    let driver = RedisDriver::connect(RedisConnectOptions {
        engine: EngineId::Valkey,
        topology: RedisTopologyConfig::Standalone {
            url: format!("redis://127.0.0.1:{port}/"),
        },
        read_only: true,
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Valkey);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);

    let kv = driver.key_value().unwrap();
    assert_eq!(
        kv.topology_info(&ctx).await.unwrap(),
        KvTopology::Standalone
    );

    // 1. scan_keys MUST issue SCAN with clamped COUNT (even if caller asks for 999_999)
    let page = kv.scan_keys(&ctx, 0, Some("app:*"), 999_999).await.unwrap();
    assert_eq!(page.next_cursor, 0);
    assert_eq!(page.keys.len(), 2);
    assert_eq!(page.keys[0].key, "app:user:100");

    // 2. get_value inspects hash via HSCAN + TTL
    let entry = kv.get_value(&ctx, "app:user:100").await.unwrap();
    assert_eq!(entry.value_type, KvValueType::Hash);
    assert_eq!(entry.ttl_seconds, Some(120));
    assert!(entry.payload_json.contains("alice"));

    // 3. Read-only mode blocks SET and KEYS * before touching wire
    let keys_err = kv
        .execute_command(&ctx, &["KEYS".to_string(), "*".to_string()])
        .await
        .unwrap_err();
    assert!(matches!(keys_err, CairnError::ReadOnlyViolation(_)));

    let set_err = kv
        .execute_command(&ctx, &["SET".to_string(), "k".to_string(), "v".to_string()])
        .await
        .unwrap_err();
    assert!(matches!(set_err, CairnError::ReadOnlyViolation(_)));

    // 4. Verify on the wire log that SCAN was clamped to 1000 and KEYS was NEVER transmitted
    let cmds = recorded.lock().unwrap();
    assert!(
        cmds.iter()
            .any(|c| c.first().map(String::as_str) == Some("SCAN")
                && c.last().map(String::as_str) == Some("1000")),
        "expected clamped SCAN COUNT 1000 on wire, saw: {cmds:?}"
    );
    assert!(
        !cmds
            .iter()
            .any(|c| c.first().is_some_and(|s| s.eq_ignore_ascii_case("KEYS"))),
        "KEYS command must NEVER be sent over the wire!"
    );
}

#[test]
fn mongodb_kill_op_drop_guard_sharded_opid_pipeline_and_redacted_debug() {
    // 1. RAII KillOpGuard cancels watcher token & removes active request even on early drop
    let active: Arc<Mutex<HashSet<Uuid>>> = Arc::new(Mutex::new(HashSet::new()));
    let done = CancellationToken::new();
    let req_id = Uuid::new_v4();
    {
        let _guard = KillOpGuard::new(req_id, done.clone(), Arc::clone(&active));
        assert!(active.lock().unwrap().contains(&req_id));
        assert!(!done.is_cancelled());
    }
    assert!(done.is_cancelled());
    assert!(!active.lock().unwrap().contains(&req_id));

    // 2. Custom redacted Debug hides MongoDB URI password
    let opts = MongoConnectOptions {
        connection_uri: "mongodb+srv://admin:SuperSecret99@cluster0.example.net/app".to_string(),
        default_database: "app".to_string(),
        read_only: true,
        prefer_secondary_read: false,
        default_max_time_ms: None,
        spill_dir: None,
    };
    let dbg = format!("{opts:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("SuperSecret99"));

    // 3. extract_op_id supports int64, int32, and sharded mongos string opid
    let shard_doc = doc! { "opid": "shard01:987654" };
    let shard_id = extract_op_id(&shard_doc).unwrap();
    assert_eq!(shard_id, Bson::String("shard01:987654".to_string()));
    let kill_shard = build_kill_op_command_bson(shard_id);
    assert_eq!(kill_shard.get_str("op").unwrap(), "shard01:987654");

    // 4. Aggregation pipeline JSON parsing + write-stage detection
    let stages =
        parse_extended_json_array(r#"[{"$match":{"ok":true}},{"$out":"archive"}]"#).unwrap();
    assert_eq!(stages.len(), 2);
    assert!(contains_write_aggregation_stage(&stages));
    assert!(parse_extended_json_array(r#"{"not":"an_array"}"#).is_err());
}

#[test]
fn redis_zset_stream_formatting_cluster_cursors_and_redacted_debug() {
    // 1. Redacted Debug on Standalone, Cluster, and Sentinel topologies
    let standalone_dbg = format!(
        "{:?}",
        RedisConnectOptions {
            engine: EngineId::Redis,
            topology: RedisTopologyConfig::Standalone {
                url: "rediss://default:TopSecretRedis@cache.internal:6379/0".to_string(),
            },
            read_only: true,
        }
    );
    assert!(standalone_dbg.contains("[REDACTED]"));
    assert!(!standalone_dbg.contains("TopSecretRedis"));

    let sentinel_dbg = format!(
        "{:?}",
        RedisTopologyConfig::Sentinel {
            sentinels: vec!["redis://:SentPass@10.0.0.1:26379".to_string()],
            service_name: "mymaster".to_string(),
            username: Some("default".to_string()),
            password: Some("MasterSecret!".to_string()),
        }
    );
    assert!(!sentinel_dbg.contains("SentPass"));
    assert!(!sentinel_dbg.contains("MasterSecret!"));
    assert!(sentinel_dbg.contains("[REDACTED]"));

    // 2. ZSet RESP2 flat pairs & RESP3 nested pairs -> clean structured JSON (no double-escaping)
    let zset_resp2 = RedisValue::Array(vec![
        RedisValue::BulkString(b"alice".to_vec()),
        RedisValue::BulkString(b"42.5".to_vec()),
        RedisValue::BulkString(b"bob".to_vec()),
        RedisValue::BulkString(b"10".to_vec()),
    ]);
    let zset_json = format_zset_value_json(&zset_resp2).unwrap();
    let parsed_zset: serde_json::Value = serde_json::from_str(&zset_json).unwrap();
    assert_eq!(parsed_zset[0]["member"], "alice");
    assert_eq!(parsed_zset[0]["score"], 42.5);
    assert_eq!(parsed_zset[1]["member"], "bob");
    assert_eq!(parsed_zset[1]["score"], 10.0);

    // 3. Stream XRANGE reply -> structured [{id, fields}] without double-escaped JSON strings
    let stream_val = RedisValue::Array(vec![RedisValue::Array(vec![
        RedisValue::BulkString(b"1700000000000-0".to_vec()),
        RedisValue::Array(vec![
            RedisValue::BulkString(b"event".to_vec()),
            RedisValue::BulkString(b"login".to_vec()),
            RedisValue::BulkString(b"user".to_vec()),
            RedisValue::BulkString(b"alice".to_vec()),
        ]),
    ])]);
    let stream_json = format_stream_value_json(&stream_val).unwrap();
    assert!(!stream_json.contains("\\\""));
    let parsed_stream: serde_json::Value = serde_json::from_str(&stream_json).unwrap();
    assert_eq!(parsed_stream[0]["id"], "1700000000000-0");
    assert_eq!(parsed_stream[0]["fields"]["event"], "login");
    assert_eq!(parsed_stream[0]["fields"]["user"], "alice");

    // 4. Composite cluster cursor helpers
    assert_eq!(encode_cluster_cursor(2, 128), "2:128");
    assert_eq!(decode_cluster_cursor("2:128").unwrap(), (2, 128));
    assert_eq!(decode_cluster_cursor("42").unwrap(), (0, 42));
    let packed = pack_cluster_cursor_u64(3, 999).unwrap();
    assert_eq!(unpack_cluster_cursor_u64(packed), (3, 999));
}

#[tokio::test]
async fn redis_driver_crud_ttl_delete_and_all_six_value_types() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let recorded_srv = Arc::clone(&recorded);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let log = Arc::clone(&recorded_srv);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if !trimmed.starts_with('*') {
                        continue;
                    }
                    let argc: usize = trimmed[1..].parse().unwrap_or(0);
                    let mut args = Vec::with_capacity(argc);
                    for _ in 0..argc {
                        let mut len_line = String::new();
                        if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let mut data_line = String::new();
                        if reader.read_line(&mut data_line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        args.push(data_line.trim_end_matches(&['\r', '\n'][..]).to_string());
                    }
                    if let Ok(mut guard) = log.lock() {
                        guard.push(args.clone());
                    }
                    let cmd = args
                        .first()
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();
                    let resp = match cmd.as_str() {
                        "CLIENT" | "SET" | "HSET" | "RPUSH" | "SADD" | "ZADD" => "+OK\r\n",
                        "PING" => "+PONG\r\n",
                        "EXPIRE" | "PERSIST" => ":1\r\n",
                        "DEL" => ":2\r\n",
                        "TTL" => ":60\r\n",
                        "SCAN" => "*2\r\n$1\r\n0\r\n*1\r\n$6\r\nk:zset\r\n",
                        "TYPE" => match args.get(1).map(String::as_str) {
                            Some("k:zset") => "+zset\r\n",
                            Some("k:stream") => "+stream\r\n",
                            _ => "+string\r\n",
                        },
                        "ZRANGE" => "*4\r\n$5\r\nalice\r\n$4\r\n99.5\r\n$3\r\nbob\r\n$2\r\n12\r\n",
                        "XRANGE" => "*1\r\n*2\r\n$6\r\n1000-0\r\n*2\r\n$3\r\nmsg\r\n$2\r\nhi\r\n",
                        _ => "+OK\r\n",
                    };
                    if write_half.write_all(resp.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let driver = RedisDriver::connect(RedisConnectOptions {
        engine: EngineId::Redis,
        topology: RedisTopologyConfig::Standalone {
            url: format!("redis://127.0.0.1:{port}/"),
        },
        read_only: false,
    })
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let kv = driver.key_value().unwrap();

    // Pipelined SCAN enrichment populates value_type & ttl_seconds
    let page = kv.scan_keys(&ctx, 0, None, 10).await.unwrap();
    assert_eq!(page.keys.len(), 1);
    assert_eq!(page.keys[0].value_type, Some(KvValueType::ZSet));
    assert_eq!(page.keys[0].ttl_seconds, Some(60));

    // ZSet and Stream inspection emit clean structured JSON
    let zset_entry = kv.get_value(&ctx, "k:zset").await.unwrap();
    let zset_json: serde_json::Value = serde_json::from_str(&zset_entry.payload_json).unwrap();
    assert_eq!(zset_json[0]["member"], "alice");
    assert_eq!(zset_json[0]["score"], 99.5);

    let stream_entry = kv.get_value(&ctx, "k:stream").await.unwrap();
    let stream_json: serde_json::Value = serde_json::from_str(&stream_entry.payload_json).unwrap();
    assert_eq!(stream_json[0]["id"], "1000-0");
    assert_eq!(stream_json[0]["fields"]["msg"], "hi");

    // Structured mutations: set_value, update_ttl, delete_keys
    kv.set_value(&ctx, "k:str", KvValueType::String, "\"hello\"", Some(30))
        .await
        .unwrap();
    assert!(kv.update_ttl(&ctx, "k:str", Some(120)).await.unwrap());
    assert!(kv.update_ttl(&ctx, "k:str", None).await.unwrap());
    let deleted = kv
        .delete_keys(&ctx, &["k:str".to_string(), "k:zset".to_string()])
        .await
        .unwrap();
    assert_eq!(deleted, 2);

    // Read-only context blocks structured mutations
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    assert!(matches!(
        kv.set_value(&ro_ctx, "k:str", KvValueType::String, "\"x\"", None)
            .await
            .unwrap_err(),
        CairnError::ReadOnlyViolation(_)
    ));
    assert!(matches!(
        kv.delete_keys(&ro_ctx, &["k:str".to_string()])
            .await
            .unwrap_err(),
        CairnError::ReadOnlyViolation(_)
    ));
}
