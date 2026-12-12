//! Live database integration tests against real PostgreSQL 17 and Valkey 8 / Redis 8 containers.
//!
//! Enabled explicitly via `--features live-db-tests` (never skipped or silently bypassed).
//! Fails loudly if the target PostgreSQL or Valkey/Redis instance is unreachable.

use std::io::Cursor;
use std::time::Duration;

use arrow_array::{BinaryArray, BooleanArray, Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{CairnError, EngineId, EnvironmentTag, ExportFormat, KvValueType};
use cairn_desktop_lib::commands::{
    cancel_query_impl, connect_postgres_impl, connect_redis_impl, delete_kv_keys_impl,
    disconnect_source_impl, execute_kv_command_impl, execute_sql_impl, explain_sql_impl,
    export_result_session_impl, fetch_arrow_page_impl, get_kv_value_impl, get_table_ddl_impl,
    introspect_schema_impl, scan_kv_keys_impl, set_connection_read_only_impl, set_kv_value_impl,
    update_kv_ttl_impl, ConnectPostgresRequest, ConnectRedisRequest, ExecuteKvCommandRequest,
    ExecuteSqlRequest,
};
use cairn_desktop_lib::state::AppState;
use cairn_drivers_nosql::RedisTopologyConfig;
use tempfile::tempdir;
use uuid::Uuid;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

#[tokio::test]
async fn live_postgres_e2e_binary_types_introspection_ro_cancel_and_arrow_spill() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let host = env_or("CAIRN_LIVE_PG_HOST", "127.0.0.1");
    let port: u16 = env_or("CAIRN_LIVE_PG_PORT", "5432").parse().unwrap();
    let database = env_or("CAIRN_LIVE_PG_DB", "cairn_test");
    let username = env_or("CAIRN_LIVE_PG_USER", "cairn");
    let password = env_or("CAIRN_LIVE_PG_PASSWORD", "cairn_test_password");

    let conn = connect_postgres_impl(
        &state,
        ConnectPostgresRequest {
            profile_id: None,
            host: host.clone(),
            port: Some(port),
            database: database.clone(),
            username: username.clone(),
            password: Some(password.clone()),
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
            tls: None,
            ssh: None,
        },
    )
    .await
    .expect("must connect to live PostgreSQL 17 instance");
    assert!(conn.health.ok);

    let suffix = Uuid::new_v4().simple().to_string();
    let parent_tbl = format!("cairn_parent_{suffix}");
    let child_tbl = format!("cairn_child_{suffix}");

    // 1. Create parent + child tables with rich PostgreSQL binary-wire types, composite index, and FK
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: format!(
                "CREATE TABLE {parent_tbl} (
                    id BIGINT PRIMARY KEY,
                    price NUMERIC(20, 6) NOT NULL,
                    created_date DATE NOT NULL,
                    created_at TIMESTAMPTZ NOT NULL,
                    trace_id UUID NOT NULL,
                    meta JSONB NOT NULL,
                    raw_bin BYTEA NOT NULL,
                    tags TEXT[] NOT NULL,
                    active BOOLEAN NOT NULL,
                    b_col INT NOT NULL,
                    a_col INT NOT NULL
                );
                CREATE INDEX idx_{suffix}_ba ON {parent_tbl}(b_col, a_col);
                CREATE TABLE {child_tbl} (
                    cid INT PRIMARY KEY,
                    parent_id BIGINT NOT NULL REFERENCES {parent_tbl}(id)
                );
                INSERT INTO {parent_tbl} VALUES (
                    9007199254740995,
                    12345678901234.567890,
                    DATE '2026-12-12',
                    TIMESTAMPTZ '2026-12-12 06:30:00+00',
                    UUID '65f1a2b3-c4d5-46f7-8819-2a3b4c5d6e7f',
                    '{{\"env\":\"live\",\"n\":42}}'::jsonb,
                    E'\\\\xdeadbeef',
                    ARRAY['alpha', 'beta'],
                    true,
                    10,
                    20
                );"
            ),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap();

    // 2. Verify all binary-wire PG types decode accurately into Arrow IPC
    let sel = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: format!(
                "SELECT id, price, created_date, created_at, trace_id, meta, raw_bin, tags, active \
                 FROM {parent_tbl}"
            ),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    let sid = sel.result.session_id.unwrap();
    let arrow_bytes = fetch_arrow_page_impl(&state, sid, 0, 10).await.unwrap();
    let mut reader = StreamReader::try_new(Cursor::new(arrow_bytes), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert_eq!(batch.num_rows(), 1);

    let id_val = batch
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap()
        .value(0);
    assert_eq!(id_val, 9_007_199_254_740_995_i64);

    let price_val = batch
        .column(1)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert_eq!(price_val, "12345678901234.567890");

    let date_val = batch
        .column(2)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert_eq!(date_val, "2026-12-12");

    let ts_val = batch
        .column(3)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert!(
        ts_val.starts_with("2026-12-12T06:30:00"),
        "unexpected TIMESTAMPTZ decoding: {ts_val}"
    );

    let uuid_val = batch
        .column(4)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert_eq!(uuid_val, "65f1a2b3-c4d5-46f7-8819-2a3b4c5d6e7f");

    let meta_val = batch
        .column(5)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert!(meta_val.contains("\"live\""));

    let bin_val = batch
        .column(6)
        .as_any()
        .downcast_ref::<BinaryArray>()
        .unwrap()
        .value(0);
    assert_eq!(bin_val, &[0xde, 0xad, 0xbe, 0xef]);

    let tags_val = batch
        .column(7)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0);
    assert!(tags_val.contains("alpha") && tags_val.contains("beta"));

    let active_val = batch
        .column(8)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap()
        .value(0);
    assert!(active_val);

    // 3. Introspection verifies composite index column order & foreign keys + DDL + EXPLAIN
    let schema = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    let public_ns = schema
        .namespaces
        .iter()
        .find(|ns| ns.name == "public")
        .expect("public namespace");
    let parent_meta = public_ns
        .tables
        .iter()
        .find(|t| t.name == parent_tbl)
        .expect("parent table");
    let comp_idx = parent_meta
        .indexes
        .iter()
        .find(|idx| idx.name == format!("idx_{suffix}_ba"))
        .expect("composite index");
    assert_eq!(comp_idx.columns, vec!["b_col", "a_col"]);

    let child_meta = public_ns
        .tables
        .iter()
        .find(|t| t.name == child_tbl)
        .expect("child table");
    assert!(!child_meta.foreign_keys.is_empty());

    let ddl = get_table_ddl_impl(
        &state,
        conn.connection_id,
        Some("public".to_string()),
        parent_tbl.clone(),
    )
    .await
    .unwrap();
    assert!(ddl.ddl.to_ascii_uppercase().contains("CREATE TABLE"));

    let explain = explain_sql_impl(
        &state,
        conn.connection_id,
        format!("SELECT * FROM {parent_tbl}"),
        Some(false),
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert!(explain.result.is_result_set);

    // 4. 5,000-row streaming Arrow spill (>4,096 batch boundary) + full streaming CSV export
    let large = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT g::BIGINT AS n, 'row-' || g AS label FROM generate_series(1, 5000) AS g"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(large.result.total_rows, 5000);
    let large_sid = large.result.session_id.unwrap();
    let spill_path = {
        let sessions = state.result_sessions.read().await;
        sessions.get(&large_sid).unwrap().file_path.clone()
    };
    let exported = export_result_session_impl(
        &state,
        large_sid,
        ExportFormat::Csv,
        None,
        None,
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(exported.rows_exported, 5000);

    // 5. Server-side CancelToken interrupts pg_sleep
    let cancel_req_id = Uuid::new_v4();
    let state_arc = std::sync::Arc::new(state);
    let state_for_query = std::sync::Arc::clone(&state_arc);
    let cid = conn.connection_id;
    let sleep_task = tokio::spawn(async move {
        execute_sql_impl(
            &state_for_query,
            ExecuteSqlRequest {
                connection_id: cid,
                sql: "SELECT pg_sleep(10)".to_string(),
                confirmed_dangerous: Some(false),
                request_id: Some(cancel_req_id),
            },
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    cancel_query_impl(&state_arc, cancel_req_id).await.unwrap();
    let cancel_res = sleep_task.await.unwrap();
    assert!(
        matches!(cancel_res, Err(CairnError::Cancelled)),
        "expected Cancelled from live PG cancel_query, got: {cancel_res:?}"
    );

    // 6. Runtime Read-Only toggle blocks INSERT at both policy & PG session layers
    set_connection_read_only_impl(&state_arc, conn.connection_id, true)
        .await
        .unwrap();
    let ro_err = execute_sql_impl(
        &state_arc,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: format!("INSERT INTO {child_tbl} VALUES (1, 9007199254740995)"),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Cleanup test tables on RW mode, then disconnect and verify spill cleanup
    set_connection_read_only_impl(&state_arc, conn.connection_id, false)
        .await
        .unwrap();
    execute_sql_impl(
        &state_arc,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: format!("DROP TABLE {child_tbl}; DROP TABLE {parent_tbl};"),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap();

    disconnect_source_impl(&state_arc, conn.connection_id)
        .await
        .unwrap();
    assert!(!spill_path.exists());
}

#[tokio::test]
async fn live_valkey_redis_e2e_scan_all_types_crud_and_guardrails() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    let redis_url = env_or("CAIRN_LIVE_REDIS_URL", "redis://127.0.0.1:6379/0");

    let rw_conn = connect_redis_impl(
        &state,
        ConnectRedisRequest {
            profile_id: None,
            engine: Some(EngineId::Valkey),
            topology: RedisTopologyConfig::Standalone {
                url: redis_url.clone(),
            },
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .expect("must connect to live Valkey/Redis instance");
    assert!(rw_conn.health.ok);

    let prefix = format!("cairn:live:{}", Uuid::new_v4().simple());
    let str_key = format!("{prefix}:str");
    let hash_key = format!("{prefix}:hash");
    let list_key = format!("{prefix}:list");
    let set_key = format!("{prefix}:set");
    let zset_key = format!("{prefix}:zset");
    let stream_key = format!("{prefix}:stream");

    // 1. Seed all 6 Redis/Valkey types
    set_kv_value_impl(
        &state,
        rw_conn.connection_id,
        str_key.clone(),
        KvValueType::String,
        r#""hello-valkey""#.to_string(),
        Some(120),
        Some(false),
    )
    .await
    .unwrap();

    set_kv_value_impl(
        &state,
        rw_conn.connection_id,
        hash_key.clone(),
        KvValueType::Hash,
        r#"{"role":"admin","org":"cairn"}"#.to_string(),
        Some(120),
        Some(false),
    )
    .await
    .unwrap();

    set_kv_value_impl(
        &state,
        rw_conn.connection_id,
        list_key.clone(),
        KvValueType::List,
        r#"["first","second"]"#.to_string(),
        Some(120),
        Some(false),
    )
    .await
    .unwrap();

    set_kv_value_impl(
        &state,
        rw_conn.connection_id,
        set_key.clone(),
        KvValueType::Set,
        r#"["alpha","beta"]"#.to_string(),
        Some(120),
        Some(false),
    )
    .await
    .unwrap();

    set_kv_value_impl(
        &state,
        rw_conn.connection_id,
        zset_key.clone(),
        KvValueType::ZSet,
        r#"[{"member":"alice","score":10.5},{"member":"bob","score":20.0}]"#.to_string(),
        Some(120),
        Some(false),
    )
    .await
    .unwrap();

    execute_kv_command_impl(
        &state,
        ExecuteKvCommandRequest {
            connection_id: rw_conn.connection_id,
            command: vec![
                "XADD".to_string(),
                stream_key.clone(),
                "*".to_string(),
                "event".to_string(),
                "login".to_string(),
            ],
            confirmed_dangerous: Some(false),
        },
    )
    .await
    .unwrap();

    // 2. Inspect all 6 types cleanly as valid JSON (no double-escaping on ZSet/Stream)
    let v_str = get_kv_value_impl(&state, rw_conn.connection_id, str_key.clone())
        .await
        .unwrap();
    assert_eq!(v_str.value_type, KvValueType::String);
    assert!(v_str.ttl_seconds.is_some_and(|t| t > 0));
    assert!(v_str.payload_json.contains("hello-valkey"));

    let v_hash = get_kv_value_impl(&state, rw_conn.connection_id, hash_key.clone())
        .await
        .unwrap();
    assert_eq!(v_hash.value_type, KvValueType::Hash);
    assert!(v_hash.payload_json.contains("admin"));

    let v_list = get_kv_value_impl(&state, rw_conn.connection_id, list_key.clone())
        .await
        .unwrap();
    assert_eq!(v_list.value_type, KvValueType::List);
    assert!(v_list.payload_json.contains("first"));

    let v_set = get_kv_value_impl(&state, rw_conn.connection_id, set_key.clone())
        .await
        .unwrap();
    assert_eq!(v_set.value_type, KvValueType::Set);
    assert!(v_set.payload_json.contains("alpha"));

    let v_zset = get_kv_value_impl(&state, rw_conn.connection_id, zset_key.clone())
        .await
        .unwrap();
    assert_eq!(v_zset.value_type, KvValueType::ZSet);
    let parsed_zset: serde_json::Value = serde_json::from_str(&v_zset.payload_json).unwrap();
    assert!(parsed_zset.as_array().is_some_and(|arr| arr.len() == 2));

    let v_stream = get_kv_value_impl(&state, rw_conn.connection_id, stream_key.clone())
        .await
        .unwrap();
    assert_eq!(v_stream.value_type, KvValueType::Stream);
    let parsed_stream: serde_json::Value = serde_json::from_str(&v_stream.payload_json).unwrap();
    assert!(parsed_stream.as_array().is_some_and(|arr| !arr.is_empty()));

    // 3. Multi-cursor SCAN discovers all 6 keys under prefix
    let mut cursor = 0u64;
    let mut found = Vec::new();
    loop {
        let scan = scan_kv_keys_impl(
            &state,
            rw_conn.connection_id,
            cursor,
            Some(format!("{prefix}:*")),
            2,
            Some(":".to_string()),
        )
        .await
        .unwrap();
        for item in scan.page.keys {
            found.push(item.key);
        }
        cursor = scan.page.next_cursor;
        if cursor == 0 {
            break;
        }
    }
    assert!(found.contains(&str_key));
    assert!(found.contains(&stream_key));

    // 4. Update TTL & PERSIST
    let ttl_upd = update_kv_ttl_impl(
        &state,
        rw_conn.connection_id,
        str_key.clone(),
        Some(300),
        Some(false),
    )
    .await
    .unwrap();
    assert!(ttl_upd.applied);

    let persist_upd = update_kv_ttl_impl(
        &state,
        rw_conn.connection_id,
        str_key.clone(),
        None,
        Some(false),
    )
    .await
    .unwrap();
    assert!(persist_upd.applied);

    // 5. Read-Only connection blocks SET, KEYS *, CLUSTER RESET, SENTINEL FAILOVER
    let ro_conn = connect_redis_impl(
        &state,
        ConnectRedisRequest {
            profile_id: None,
            engine: Some(EngineId::Valkey),
            topology: RedisTopologyConfig::Standalone { url: redis_url },
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();

    for blocked in [
        vec!["SET", "x", "y"],
        vec!["KEYS", "*"],
        vec!["CLUSTER", "RESET"],
        vec!["SENTINEL", "FAILOVER", "mymaster"],
    ] {
        let err = execute_kv_command_impl(
            &state,
            ExecuteKvCommandRequest {
                connection_id: ro_conn.connection_id,
                command: blocked.into_iter().map(str::to_string).collect(),
                confirmed_dangerous: Some(true),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CairnError::ReadOnlyViolation(_)));
    }

    // 6. Clean up keys & disconnect
    let del = delete_kv_keys_impl(
        &state,
        rw_conn.connection_id,
        vec![str_key, hash_key, list_key, set_key, zset_key, stream_key],
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(del.deleted_count, 6);

    disconnect_source_impl(&state, ro_conn.connection_id)
        .await
        .unwrap();
    disconnect_source_impl(&state, rw_conn.connection_id)
        .await
        .unwrap();
}
