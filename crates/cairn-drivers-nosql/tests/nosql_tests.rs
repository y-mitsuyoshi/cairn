use std::str::FromStr;
use std::sync::{Arc, Mutex};

use bson::oid::ObjectId;
use bson::{doc, Binary, DateTime, Decimal128};
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext, KvTopology,
    KvValueType, NdjsonPageWriter,
};
use cairn_drivers_nosql::{
    build_current_op_command, build_kill_op_command, build_operation_comment, build_prefix_tree,
    contains_write_aggregation_stage, document_to_extended_json, parse_extended_json_document,
    RedisConnectOptions, RedisDriver, RedisTopologyConfig,
};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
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
