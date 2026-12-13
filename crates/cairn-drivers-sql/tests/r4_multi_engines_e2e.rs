#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arrow_array::{
    Array, BinaryArray, BooleanArray, Float64Array, Int32Array, Int64Array, StringArray,
    UInt64Array,
};
use arrow_ipc::reader::StreamReader;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext,
    RelationalExecutionOutcome, SecretString, SqlDialect,
};
use cairn_drivers_sql::cassandra::wire::{
    encode_sasl_plain_auth_response, OP_AUTHENTICATE, OP_AUTH_RESPONSE, OP_AUTH_SUCCESS, OP_QUERY,
    OP_RESULT, OP_STARTUP,
};
use cairn_drivers_sql::mssql::wire::{
    encode_utf16le, obfuscate_tds_password, DONE_ATTN, DONE_COUNT, PRELOGIN_ENCRYPT_NOT_SUP,
    TDS_PACKET_ATTENTION, TDS_PACKET_LOGIN7, TDS_PACKET_PRELOGIN, TDS_PACKET_SQL_BATCH,
    TDS_PACKET_TABULAR_RESULT, TDS_STATUS_EOM,
};
use cairn_drivers_sql::{
    detect_pg_flavor, is_cql_read_only_safe, BigQueryConnectOptions, BigQueryDriver,
    CassandraConnectOptions, CassandraDriver, ClickHouseConnectOptions, ClickHouseDriver,
    LibsqlConnectOptions, LibsqlDriver, MssqlConnectOptions, MssqlDriver, MysqlConnectOptions,
    PgFlavor, PostgresConnectOptions, SshAuth, SshTunnelConfig, TlsConfig,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

async fn read_mock_http_request(sock: &mut TcpStream) -> Option<(String, String, String, String)> {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let h_str = String::from_utf8_lossy(&raw[..pos]);
                for line in h_str.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
                header_end = Some(pos + 4);
            }
        }
        if let Some(he) = header_end {
            if raw.len() >= he + content_len {
                break;
            }
        }
    }
    if raw.is_empty() {
        return None;
    }
    let he = header_end?;
    let header_block = String::from_utf8_lossy(&raw[..he - 4]).into_owned();
    let body = String::from_utf8_lossy(&raw[he..he + content_len]).into_owned();
    let first = header_block.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    Some((method, path, header_block, body))
}

async fn write_http_response(
    sock: &mut TcpStream,
    status: u16,
    content_type: &str,
    extra_headers: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
}

#[tokio::test]
async fn clickhouse_e2e_streaming_arrow_spill_readonly_kill_introspect_explain_and_table_info() {
    let dir = tempdir().unwrap();
    let seen_kills: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_kills_srv = Arc::clone(&seen_kills);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let kills = Arc::clone(&seen_kills_srv);
            tokio::spawn(async move {
                let Some((_method, path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                // Credentials MUST travel strictly in headers, never URL query!
                assert!(!path.contains("password="));
                assert!(headers.contains("X-ClickHouse-User: analyst"));
                assert!(headers.contains("X-ClickHouse-Key: ch-super-secret"));

                let sql = body.trim();
                if sql.starts_with("KILL QUERY") {
                    kills.lock().unwrap().push(sql.to_string());
                    write_http_response(&mut sock, 200, "text/plain", "", "").await;
                    return;
                }
                if sql.contains("SLOW_CH_QUERY") {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    write_http_response(&mut sock, 200, "text/plain", "", "").await;
                    return;
                }
                if sql == "SELECT version()" {
                    write_http_response(&mut sock, 200, "text/plain", "", "24.8.1.1\n").await;
                    return;
                }
                if sql.starts_with("INSERT ") {
                    if path.contains("readonly=1") {
                        write_http_response(
                            &mut sock,
                            403,
                            "text/plain",
                            "",
                            "Code: 164. DB::Exception: Cannot execute query in readonly mode.",
                        )
                        .await;
                    } else {
                        write_http_response(
                            &mut sock,
                            200,
                            "text/plain",
                            "X-ClickHouse-Summary: {\"written_rows\":\"3\"}\r\n",
                            "",
                        )
                        .await;
                    }
                    return;
                }
                if sql.contains("FROM system.databases") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"analytics\"]\n[\"default\"]\n",
                    )
                    .await;
                    return;
                }
                if sql.contains("FROM system.tables") && sql.contains("total_bytes") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"MergeTree\",\"4200\",\"8388608\",\"event stream\"]\n",
                    )
                    .await;
                    return;
                }
                if sql.contains("FROM system.tables") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"analytics\",\"events\",\"MergeTree\"]\n",
                    )
                    .await;
                    return;
                }
                if sql.contains("FROM system.columns") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"analytics\",\"events\",\"id\",\"Int64\",\"\",1,1]\n\
                         [\"analytics\",\"events\",\"payload\",\"Nullable(String)\",\"\",0,0]\n",
                    )
                    .await;
                    return;
                }
                if sql.starts_with("SHOW CREATE TABLE") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"CREATE TABLE analytics.events (id Int64, payload Nullable(String)) ENGINE = MergeTree ORDER BY id\"]\n",
                    )
                    .await;
                    return;
                }
                if sql.starts_with("SELECT count()") {
                    write_http_response(&mut sock, 200, "application/json", "", "[\"4200\"]\n")
                        .await;
                    return;
                }
                if sql.starts_with("EXPLAIN json = 1") {
                    let plan = r#"[{"Plan":{"Node Type":"Expression","Plans":[{"Node Type":"ReadFromMergeTree","Description":"analytics.events"}]}}]"#;
                    write_http_response(&mut sock, 200, "application/json", "", plan).await;
                    return;
                }
                if sql.contains("FROM system.metrics") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"Query\",\"4\",\"Number of executing queries\"]\n",
                    )
                    .await;
                    return;
                }
                if sql.contains("FROM system.processes") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        "",
                        "[\"q1\",\"analyst\",\"127.0.0.1\",\"analytics\",\"Select\",\"120\",\"SELECT 1\"]\n",
                    )
                    .await;
                    return;
                }

                // Stream 4,200 rows crossing STREAM_BATCH_ROWS=4096 with Int64 > 2^53!
                assert!(path.contains("readonly=1"));
                assert!(path.contains("query_id=cairn_"));
                assert!(path.contains("JSONCompactEachRowWithNamesAndTypes"));
                let mut ndjson = String::with_capacity(4200 * 48);
                ndjson.push_str("[\"big_id\",\"u_id\",\"score\",\"ok\",\"tag\"]\n");
                ndjson
                    .push_str("[\"Int64\",\"UInt64\",\"Nullable(Float64)\",\"Bool\",\"String\"]\n");
                for i in 0..4_200u64 {
                    let big = 9_007_199_254_740_993_u64 + i;
                    ndjson.push_str(&format!("[\"{big}\",\"{i}\",1.25,true,\"row-{i}\"]\n"));
                }
                write_http_response(&mut sock, 200, "application/x-ndjson", "", &ndjson).await;
            });
        }
    });

    let driver = Arc::new(
        ClickHouseDriver::connect(
            ClickHouseConnectOptions {
                host: "127.0.0.1".to_string(),
                port,
                database: Some("analytics".to_string()),
                username: "analyst".to_string(),
                password: Some(SecretString::new("ch-super-secret")),
                read_only: true,
                tls: TlsConfig::default(),
                spill_dir: Some(dir.path().to_path_buf()),
                connect_timeout: Some(Duration::from_secs(5)),
                io_timeout: Some(Duration::from_secs(10)),
            },
            None,
        )
        .await
        .unwrap(),
    );

    assert_eq!(driver.engine_id(), EngineId::ClickHouse);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();
    assert_eq!(rel.dialect(), SqlDialect::ClickHouse);

    // Ping & Introspect & DDL & Table Info & EXPLAIN
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.server_version.unwrap().contains("24.8.1.1"));

    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "analytics");
    assert_eq!(schema.namespaces[0].tables[0].name, "events");
    assert!(schema.namespaces[0].tables[0].columns[0].is_primary_key);

    let ddl = rel
        .get_table_ddl(&ctx, Some("analytics"), "events")
        .await
        .unwrap();
    assert!(ddl.contains("ENGINE = MergeTree"));

    let info = rel
        .get_table_info(&ctx, Some("analytics"), "events")
        .await
        .unwrap();
    assert_eq!(info.exact_row_count, Some(4200));
    assert_eq!(info.data_size_bytes, Some(8_388_608));
    assert_eq!(info.engine_name.as_deref(), Some("MergeTree"));

    let plan = rel
        .explain_structured(&ctx, "SELECT * FROM events", false)
        .await
        .unwrap();
    assert_eq!(plan.engine, EngineId::ClickHouse);
    assert!(plan.warnings.iter().any(|w| w.code == "FULL_TABLE_SCAN"));

    // 4,200-row streaming Arrow IPC spill with exact 64-bit integer fidelity
    let outcome = rel
        .execute_query(&ctx, "SELECT big_id, u_id, score, ok, tag FROM events")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };
    assert_eq!(handle.total_rows, 4_200);
    let slice = handle.read_slice_ipc(4095, 3).unwrap();
    let reader = StreamReader::try_new(Cursor::new(slice), None).unwrap();
    let mut bigs = Vec::new();
    let mut us = Vec::new();
    for b in reader {
        let batch = b.unwrap();
        let c0 = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let c1 = batch
            .column(1)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        for i in 0..batch.num_rows() {
            bigs.push(c0.value(i));
            us.push(c1.value(i));
        }
    }
    assert_eq!(
        bigs,
        vec![
            9_007_199_254_740_993 + 4095,
            9_007_199_254_740_993 + 4096,
            9_007_199_254_740_993 + 4097
        ]
    );
    assert_eq!(us, vec![4095, 4096, 4097]);

    // Read-only blocks INSERT with readonly=1; toggling RW allows INSERT & parses X-ClickHouse-Summary
    let ro_err = rel
        .execute_query(&ctx, "INSERT INTO events VALUES (1, 'a')")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    rel.set_read_only(false).await.unwrap();
    let rw_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let aff = rel
        .execute_query(&rw_ctx, "INSERT INTO events VALUES (1, 'a')")
        .await
        .unwrap();
    assert!(matches!(
        aff,
        RelationalExecutionOutcome::Affected {
            rows_affected: 3,
            ..
        }
    ));

    // Cancellation sends out-of-band KILL QUERY WHERE query_id = 'cairn_...' SYNC
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let tok = cancel_ctx.cancel.clone();
    let drv_clone = Arc::clone(&driver);
    let slow = tokio::spawn(async move {
        drv_clone
            .relational()
            .unwrap()
            .execute_query(&cancel_ctx, "SELECT /* SLOW_CH_QUERY */ 1")
            .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    tok.cancel();
    let res = tokio::time::timeout(Duration::from_secs(3), slow)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, Err(CairnError::Cancelled)));
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(seen_kills
        .lock()
        .unwrap()
        .iter()
        .any(|k| k.contains("KILL QUERY WHERE query_id = 'cairn_")));

    driver.disconnect().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn bigquery_e2e_dry_run_ro_gate_paginated_arrow_spill_cancel_introspect_and_table_info() {
    let dir = tempdir().unwrap();

    // Security check: plaintext HTTP to non-loopback host with OAuth2 token MUST be rejected
    let leak_err = BigQueryDriver::connect(BigQueryConnectOptions {
        project_id: "demo-proj".to_string(),
        dataset: None,
        location: None,
        access_token: Some(SecretString::new("ya29.SECRET")),
        endpoint_url: Some("http://untrusted.example.com:9050".to_string()),
        maximum_bytes_billed: None,
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: Some(Duration::from_secs(2)),
        io_timeout: Some(Duration::from_secs(2)),
    })
    .await;
    assert!(matches!(leak_err, Err(CairnError::Tls(_))));

    let seen_cancels: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cancels_srv = Arc::clone(&seen_cancels);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let cancels = Arc::clone(&seen_cancels_srv);
            tokio::spawn(async move {
                let Some((method, path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                // Never send Authorization over plaintext HTTP!
                assert!(!headers.to_ascii_lowercase().contains("authorization:"));

                let payload = if method == "GET" && path.contains("/datasets?") {
                    serde_json::json!({
                        "datasets": [{ "datasetReference": { "datasetId": "warehouse" } }]
                    })
                } else if method == "GET" && path.contains("/datasets/warehouse/tables?") {
                    serde_json::json!({
                        "tables": [{ "tableReference": { "tableId": "orders" } }]
                    })
                } else if method == "GET" && path.ends_with("/datasets/warehouse/tables/orders") {
                    serde_json::json!({
                        "type": "TABLE",
                        "numRows": "250",
                        "numBytes": "65536",
                        "description": "warehouse orders",
                        "schema": {
                            "fields": [
                                { "name": "order_id", "type": "INT64", "mode": "REQUIRED" },
                                { "name": "amount", "type": "FLOAT64", "mode": "NULLABLE" }
                            ]
                        }
                    })
                } else if method == "POST" && path.contains("/jobs/") && path.contains("/cancel") {
                    cancels.lock().unwrap().push(path.clone());
                    serde_json::json!({ "job": { "status": { "state": "DONE" } } })
                } else if method == "POST" && path.ends_with("/jobs") {
                    let req_json: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let q_cfg = &req_json["configuration"]["query"];
                    assert!(q_cfg.get("maximumBytesBilled").is_some());
                    let sql = q_cfg["query"].as_str().unwrap_or("");
                    let dry_run = req_json["configuration"]
                        .get("dryRun")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if dry_run {
                        let stmt_type = if sql.to_ascii_uppercase().starts_with("DELETE") {
                            "DELETE"
                        } else {
                            "SELECT"
                        };
                        serde_json::json!({
                            "statistics": {
                                "totalBytesProcessed": "1048576",
                                "query": { "statementType": stmt_type }
                            }
                        })
                    } else if sql.contains("SLOW_BQ_JOB") {
                        serde_json::json!({ "jobReference": { "jobId": "job-slow", "location": "US" } })
                    } else {
                        serde_json::json!({
                            "jobReference": { "jobId": "job-paged", "location": "US" },
                            "statistics": {
                                "query": {
                                    "queryPlan": [{
                                        "name": "S00: Input",
                                        "status": "COMPLETE",
                                        "recordsRead": "2",
                                        "recordsWritten": "2",
                                        "computeMsAvg": "4.5"
                                    }]
                                }
                            }
                        })
                    }
                } else if method == "GET" && path.contains("/queries/job-slow") {
                    serde_json::json!({ "jobComplete": false })
                } else if method == "GET" && path.contains("/queries/job-paged") {
                    if path.contains("pageToken=tok2") {
                        serde_json::json!({
                            "jobComplete": true,
                            "rows": [{
                                "f": [
                                    { "v": "9007199254740995" },
                                    { "v": "false" },
                                    { "v": BASE64_STANDARD.encode(b"\xde\xad") }
                                ]
                            }]
                        })
                    } else {
                        serde_json::json!({
                            "jobComplete": true,
                            "pageToken": "tok2",
                            "schema": {
                                "fields": [
                                    { "name": "id", "type": "INT64", "mode": "REQUIRED" },
                                    { "name": "active", "type": "BOOL", "mode": "NULLABLE" },
                                    { "name": "raw", "type": "BYTES", "mode": "NULLABLE" }
                                ]
                            },
                            "rows": [{
                                "f": [
                                    { "v": "9007199254740993" },
                                    { "v": "true" },
                                    { "v": BASE64_STANDARD.encode(b"\xca\xfe") }
                                ]
                            }]
                        })
                    }
                } else {
                    serde_json::json!({})
                };
                write_http_response(&mut sock, 200, "application/json", "", &payload.to_string())
                    .await;
            });
        }
    });

    let driver = Arc::new(
        BigQueryDriver::connect(BigQueryConnectOptions {
            project_id: "demo-proj".to_string(),
            dataset: Some("warehouse".to_string()),
            location: Some("US".to_string()),
            access_token: None,
            endpoint_url: Some(format!("http://127.0.0.1:{port}")),
            maximum_bytes_billed: Some(500_000_000),
            read_only: true,
            tls: TlsConfig::default(),
            spill_dir: Some(dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(5)),
            io_timeout: Some(Duration::from_secs(5)),
        })
        .await
        .unwrap(),
    );

    assert_eq!(driver.engine_id(), EngineId::BigQuery);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();
    assert_eq!(rel.dialect(), SqlDialect::BigQuery);

    // 1. Server-side dryRun preflight blocks DELETE in Read-Only mode
    let ro_err = rel
        .execute_query(&ctx, "DELETE FROM warehouse.orders WHERE order_id = 1")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // 2. Paginated pageToken streaming into 0600 Arrow IPC preserves Int64 > 2^53 & BYTES
    let outcome = rel
        .execute_query(&ctx, "SELECT id, active, raw FROM warehouse.orders")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };
    assert_eq!(handle.total_rows, 2);
    let ipc = handle.read_slice_ipc(0, 10).unwrap();
    let reader = StreamReader::try_new(Cursor::new(ipc), None).unwrap();
    let mut ids = Vec::new();
    let mut flags = Vec::new();
    let mut bins = Vec::new();
    for b in reader {
        let batch = b.unwrap();
        let c0 = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let c1 = batch
            .column(1)
            .as_any()
            .downcast_ref::<BooleanArray>()
            .unwrap();
        let c2 = batch
            .column(2)
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            ids.push(c0.value(i));
            flags.push(c1.value(i));
            bins.push(c2.value(i).to_vec());
        }
    }
    assert_eq!(ids, vec![9_007_199_254_740_993, 9_007_199_254_740_995]);
    assert_eq!(flags, vec![true, false]);
    assert_eq!(bins, vec![vec![0xca, 0xfe], vec![0xde, 0xad]]);

    // 3. Introspect, Table Info, dryRun EXPLAIN & queryPlan EXPLAIN ANALYZE
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "warehouse");
    assert_eq!(schema.namespaces[0].tables[0].name, "orders");
    let info = rel
        .get_table_info(&ctx, Some("warehouse"), "orders")
        .await
        .unwrap();
    assert_eq!(info.exact_row_count, Some(250));
    assert_eq!(info.data_size_bytes, Some(65536));

    let dry_plan = rel
        .explain_structured(&ctx, "SELECT * FROM warehouse.orders", false)
        .await
        .unwrap();
    assert!(!dry_plan.analyzed);
    assert!(dry_plan.raw_plan.contains("1048576"));

    let analyze_plan = rel
        .explain_structured(&ctx, "SELECT * FROM warehouse.orders", true)
        .await
        .unwrap();
    assert!(analyze_plan.analyzed);
    assert_eq!(analyze_plan.root_nodes[0].node_type, "S00: Input");

    // 4. Cancel job calls POST .../jobs/job-slow/cancel
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let tok = cancel_ctx.cancel.clone();
    let drv_clone = Arc::clone(&driver);
    let slow = tokio::spawn(async move {
        drv_clone
            .relational()
            .unwrap()
            .execute_query(&cancel_ctx, "SELECT /* SLOW_BQ_JOB */ 1")
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    tok.cancel();
    let res = tokio::time::timeout(Duration::from_secs(3), slow)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, Err(CairnError::Cancelled)));
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(seen_cancels
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.contains("/jobs/job-slow/cancel")));

    driver.disconnect().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn libsql_e2e_hrana_v2_pipeline_typed_cells_batched_introspect_explain_and_table_info() {
    let dir = tempdir().unwrap();

    // Refuse transmitting auth_token over plaintext HTTP to non-loopback host
    let leak_err = LibsqlDriver::connect(LibsqlConnectOptions {
        url: "http://remote.turso.example:8080".to_string(),
        auth_token: Some(SecretString::new("eyJ.SECRET")),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: Some(Duration::from_secs(2)),
        io_timeout: Some(Duration::from_secs(2)),
    })
    .await;
    assert!(matches!(leak_err, Err(CairnError::Tls(_))));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((_method, path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                assert_eq!(path, "/v2/pipeline");
                assert!(headers.contains("Authorization: Bearer turso-dev-token"));
                let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                let reqs = parsed["requests"].as_array().unwrap();

                let mut results = Vec::new();
                for r in reqs {
                    if r["type"] == "close" {
                        results.push(
                            serde_json::json!({ "type": "ok", "response": { "type": "close" } }),
                        );
                        continue;
                    }
                    let sql = r["stmt"]["sql"].as_str().unwrap_or("");
                    let res_obj = if sql == "SELECT sqlite_version()" {
                        serde_json::json!({
                            "cols": [{ "name": "sqlite_version()", "decltype": "TEXT" }],
                            "rows": [[{ "type": "text", "value": "3.45.1-libsql" }]],
                            "affected_row_count": 0
                        })
                    } else if sql.contains("SELECT name, type FROM sqlite_master") {
                        serde_json::json!({
                            "cols": [{ "name": "name" }, { "name": "type" }],
                            "rows": [[{ "type": "text", "value": "notes" }, { "type": "text", "value": "table" }]],
                            "affected_row_count": 0
                        })
                    } else if sql.starts_with("PRAGMA table_info") {
                        serde_json::json!({
                            "cols": [{ "name": "cid" }, { "name": "name" }, { "name": "type" }, { "name": "notnull" }, { "name": "dflt_value" }, { "name": "pk" }],
                            "rows": [
                                [{ "type": "integer", "value": "0" }, { "type": "text", "value": "id" }, { "type": "text", "value": "INTEGER" }, { "type": "integer", "value": "1" }, { "type": "null" }, { "type": "integer", "value": "1" }],
                                [{ "type": "integer", "value": "1" }, { "type": "text", "value": "body" }, { "type": "text", "value": "TEXT" }, { "type": "integer", "value": "0" }, { "type": "null" }, { "type": "integer", "value": "0" }]
                            ],
                            "affected_row_count": 0
                        })
                    } else if sql.starts_with("PRAGMA index_list")
                        || sql.starts_with("PRAGMA foreign_key_list")
                    {
                        serde_json::json!({ "cols": [], "rows": [], "affected_row_count": 0 })
                    } else if sql.starts_with("SELECT type, sql FROM sqlite_master") {
                        serde_json::json!({
                            "cols": [{ "name": "type" }, { "name": "sql" }],
                            "rows": [[{ "type": "text", "value": "table" }, { "type": "text", "value": "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)" }]],
                            "affected_row_count": 0
                        })
                    } else if sql.starts_with("SELECT COUNT(*)") {
                        serde_json::json!({
                            "cols": [{ "name": "cnt" }],
                            "rows": [[{ "type": "integer", "value": "12" }]],
                            "affected_row_count": 0
                        })
                    } else if sql.starts_with("EXPLAIN QUERY PLAN") {
                        serde_json::json!({
                            "cols": [{ "name": "id" }, { "name": "parent" }, { "name": "notused" }, { "name": "detail" }],
                            "rows": [[
                                { "type": "integer", "value": "2" },
                                { "type": "integer", "value": "0" },
                                { "type": "integer", "value": "0" },
                                { "type": "text", "value": "SCAN notes" }
                            ]],
                            "affected_row_count": 0
                        })
                    } else {
                        serde_json::json!({
                            "cols": [
                                { "name": "id", "decltype": "INTEGER" },
                                { "name": "score", "decltype": "REAL" },
                                { "name": "raw", "decltype": "BLOB" },
                                { "name": "body", "decltype": "TEXT" }
                            ],
                            "rows": [[
                                { "type": "integer", "value": "9007199254740993" },
                                { "type": "float", "value": 9.75 },
                                { "type": "blob", "base64": BASE64_STANDARD.encode(b"\x01\x02\x03") },
                                { "type": "text", "value": "turso-ok" }
                            ]],
                            "affected_row_count": 0
                        })
                    };
                    results.push(serde_json::json!({
                        "type": "ok",
                        "response": { "type": "execute", "result": res_obj }
                    }));
                }

                let resp_json = serde_json::json!({ "results": results }).to_string();
                write_http_response(&mut sock, 200, "application/json", "", &resp_json).await;
            });
        }
    });

    let driver = LibsqlDriver::connect(LibsqlConnectOptions {
        url: format!("http://127.0.0.1:{port}"),
        auth_token: Some(SecretString::new("turso-dev-token")),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: Some(Duration::from_secs(5)),
        io_timeout: Some(Duration::from_secs(5)),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Libsql);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();
    assert_eq!(rel.dialect(), SqlDialect::Sqlite);

    // Read-Only blocks writes
    let ro_err = rel
        .execute_query(&ctx, "INSERT INTO notes VALUES (1, 'x')")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Query typed Hrana cells -> Arrow IPC
    let outcome = rel
        .execute_query(&ctx, "SELECT id, score, raw, body FROM notes")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };
    let ipc = handle.read_slice_ipc(0, 10).unwrap();
    let mut reader = StreamReader::try_new(Cursor::new(ipc), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert_eq!(
        batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        9_007_199_254_740_993
    );
    assert!(
        (batch
            .column(1)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(0)
            - 9.75)
            .abs()
            < 1e-9
    );
    assert_eq!(
        batch
            .column(2)
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap()
            .value(0),
        &[1u8, 2, 3]
    );
    assert_eq!(
        batch
            .column(3)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0),
        "turso-ok"
    );

    // Batched introspection, table_info & EXPLAIN QUERY PLAN
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].tables[0].name, "notes");
    assert!(schema.namespaces[0].tables[0].columns[0].is_primary_key);

    let info = rel.get_table_info(&ctx, None, "notes").await.unwrap();
    assert_eq!(info.exact_row_count, Some(12));
    assert!(info
        .ddl
        .as_deref()
        .unwrap_or("")
        .contains("CREATE TABLE notes"));

    let plan = rel
        .explain_structured(&ctx, "SELECT * FROM notes", true)
        .await
        .unwrap();
    assert_eq!(plan.engine, EngineId::Libsql);
    assert!(!plan.analyzed);
    assert!(plan.warnings.iter().any(|w| w.code == "FULL_TABLE_SCAN"));

    driver.disconnect().await.unwrap();
    server.abort();
}

fn cql_write_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn cql_write_bytes(buf: &mut Vec<u8>, data: Option<&[u8]>) {
    match data {
        None => buf.extend_from_slice(&(-1i32).to_be_bytes()),
        Some(b) => {
            buf.extend_from_slice(&(b.len() as i32).to_be_bytes());
            buf.extend_from_slice(b);
        }
    }
}

async fn write_cql_resp(sock: &mut TcpStream, stream_id: i16, opcode: u8, body: &[u8]) {
    let mut hdr = [0u8; 9];
    hdr[0] = 0x84;
    hdr[1] = 0x00;
    hdr[2..4].copy_from_slice(&stream_id.to_be_bytes());
    hdr[4] = opcode;
    hdr[5..9].copy_from_slice(&(body.len() as u32).to_be_bytes());
    sock.write_all(&hdr).await.unwrap();
    sock.write_all(body).await.unwrap();
}

#[tokio::test]
async fn cassandra_e2e_cql_v4_binary_sasl_auth_paginated_arrow_spill_ro_guard_and_introspect() {
    let dir = tempdir().unwrap();

    // Unit-check CQL RO guard blocks BEGIN BATCH / INSERT / DROP while permitting SELECT / USE
    assert!(is_cql_read_only_safe("SELECT * FROM users"));
    assert!(is_cql_read_only_safe("USE app_ks"));
    assert!(!is_cql_read_only_safe(
        "BEGIN BATCH INSERT INTO t(id) VALUES (1); APPLY BATCH;"
    ));
    assert!(!is_cql_read_only_safe(
        "BEGIN UNLOGGED BATCH UPDATE t SET v = 1 WHERE id = 1; APPLY BATCH;"
    ));
    assert!(!is_cql_read_only_safe("DROP TABLE users"));

    let expected_sasl =
        encode_sasl_plain_auth_response("cass_user", Some(&SecretString::new("cass_pass")))
            .unwrap();
    let expected_sasl_srv = expected_sasl.to_vec();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        loop {
            let mut hdr = [0u8; 9];
            if sock.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let stream_id = i16::from_be_bytes([hdr[2], hdr[3]]);
            let opcode = hdr[4];
            let len = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
            let mut body = vec![0u8; len];
            if len > 0 && sock.read_exact(&mut body).await.is_err() {
                break;
            }

            if opcode == OP_STARTUP {
                let mut auth_req = Vec::new();
                cql_write_str(
                    &mut auth_req,
                    "org.apache.cassandra.auth.PasswordAuthenticator",
                );
                write_cql_resp(&mut sock, stream_id, OP_AUTHENTICATE, &auth_req).await;
            } else if opcode == OP_AUTH_RESPONSE {
                assert_eq!(body, expected_sasl_srv);
                let mut ok_body = Vec::new();
                cql_write_bytes(&mut ok_body, None);
                write_cql_resp(&mut sock, stream_id, OP_AUTH_SUCCESS, &ok_body).await;
            } else if opcode == OP_QUERY {
                let qlen = i32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
                let cql = String::from_utf8_lossy(&body[4..4 + qlen]).into_owned();
                let flags = body[4 + qlen + 2];
                let has_paging = (flags & 0x08) != 0;

                let mut res = Vec::new();
                if cql.starts_with("USE ") {
                    res.extend_from_slice(&3i32.to_be_bytes()); // SetKeyspace
                    cql_write_str(&mut res, "app_ks");
                } else if cql.contains("FROM system.local") {
                    res.extend_from_slice(&2i32.to_be_bytes()); // Rows
                    res.extend_from_slice(&1i32.to_be_bytes()); // GLOBAL_TABLES_SPEC
                    res.extend_from_slice(&2i32.to_be_bytes()); // 2 cols
                    cql_write_str(&mut res, "system");
                    cql_write_str(&mut res, "local");
                    cql_write_str(&mut res, "release_version");
                    res.extend_from_slice(&0x000Du16.to_be_bytes()); // varchar
                    cql_write_str(&mut res, "cluster_name");
                    res.extend_from_slice(&0x000Du16.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes()); // 1 row
                    cql_write_bytes(&mut res, Some(b"5.0.2"));
                    cql_write_bytes(&mut res, Some(b"cairn-cluster"));
                } else if cql.contains("FROM system_schema.keyspaces") {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_str(&mut res, "system_schema");
                    cql_write_str(&mut res, "keyspaces");
                    cql_write_str(&mut res, "keyspace_name");
                    res.extend_from_slice(&0x000Du16.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_bytes(&mut res, Some(b"app_ks"));
                } else if cql.contains("FROM system_schema.tables") && cql.contains("comment") {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_str(&mut res, "system_schema");
                    cql_write_str(&mut res, "tables");
                    cql_write_str(&mut res, "comment");
                    res.extend_from_slice(&0x000Du16.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_bytes(&mut res, Some(b"user events"));
                } else if cql.contains("FROM system_schema.tables") {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    res.extend_from_slice(&2i32.to_be_bytes());
                    cql_write_str(&mut res, "system_schema");
                    cql_write_str(&mut res, "tables");
                    cql_write_str(&mut res, "keyspace_name");
                    res.extend_from_slice(&0x000Du16.to_be_bytes());
                    cql_write_str(&mut res, "table_name");
                    res.extend_from_slice(&0x000Du16.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_bytes(&mut res, Some(b"app_ks"));
                    cql_write_bytes(&mut res, Some(b"events"));
                } else if cql.contains("FROM system_schema.columns") {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    let is_ddl_query = !cql.contains("SELECT keyspace_name");
                    if is_ddl_query {
                        res.extend_from_slice(&4i32.to_be_bytes());
                        cql_write_str(&mut res, "system_schema");
                        cql_write_str(&mut res, "columns");
                        cql_write_str(&mut res, "column_name");
                        res.extend_from_slice(&0x000Du16.to_be_bytes());
                        cql_write_str(&mut res, "type");
                        res.extend_from_slice(&0x000Du16.to_be_bytes());
                        cql_write_str(&mut res, "kind");
                        res.extend_from_slice(&0x000Du16.to_be_bytes());
                        cql_write_str(&mut res, "position");
                        res.extend_from_slice(&0x0009u16.to_be_bytes());
                        res.extend_from_slice(&1i32.to_be_bytes());
                        cql_write_bytes(&mut res, Some(b"event_id"));
                        cql_write_bytes(&mut res, Some(b"bigint"));
                        cql_write_bytes(&mut res, Some(b"partition_key"));
                        cql_write_bytes(&mut res, Some(&0i32.to_be_bytes()));
                    } else {
                        res.extend_from_slice(&6i32.to_be_bytes());
                        cql_write_str(&mut res, "system_schema");
                        cql_write_str(&mut res, "columns");
                        for cname in ["keyspace_name", "table_name", "column_name", "type", "kind"]
                        {
                            cql_write_str(&mut res, cname);
                            res.extend_from_slice(&0x000Du16.to_be_bytes());
                        }
                        cql_write_str(&mut res, "position");
                        res.extend_from_slice(&0x0009u16.to_be_bytes());
                        res.extend_from_slice(&1i32.to_be_bytes());
                        cql_write_bytes(&mut res, Some(b"app_ks"));
                        cql_write_bytes(&mut res, Some(b"events"));
                        cql_write_bytes(&mut res, Some(b"event_id"));
                        cql_write_bytes(&mut res, Some(b"bigint"));
                        cql_write_bytes(&mut res, Some(b"partition_key"));
                        cql_write_bytes(&mut res, Some(&0i32.to_be_bytes()));
                    }
                } else if cql.contains("SELECT COUNT(*)") {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_str(&mut res, "app_ks");
                    cql_write_str(&mut res, "events");
                    cql_write_str(&mut res, "count");
                    res.extend_from_slice(&0x0002u16.to_be_bytes()); // bigint
                    res.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_bytes(&mut res, Some(&2i64.to_be_bytes()));
                } else if cql.contains("FROM system_schema.views")
                    || cql.contains("FROM system_schema.indexes")
                {
                    res.extend_from_slice(&2i32.to_be_bytes());
                    res.extend_from_slice(&1i32.to_be_bytes());
                    res.extend_from_slice(&0i32.to_be_bytes());
                    cql_write_str(&mut res, "system_schema");
                    cql_write_str(&mut res, "empty");
                    res.extend_from_slice(&0i32.to_be_bytes());
                } else {
                    // Paginated 2-page result set testing Bigint, UUID, and List<text>
                    res.extend_from_slice(&2i32.to_be_bytes()); // Rows
                    let rflags: i32 = if has_paging { 0x0001 } else { 0x0001 | 0x0002 };
                    res.extend_from_slice(&rflags.to_be_bytes());
                    res.extend_from_slice(&3i32.to_be_bytes()); // 3 cols
                    if !has_paging {
                        cql_write_bytes(&mut res, Some(b"page2-token"));
                    }
                    cql_write_str(&mut res, "app_ks");
                    cql_write_str(&mut res, "events");
                    cql_write_str(&mut res, "event_id");
                    res.extend_from_slice(&0x0002u16.to_be_bytes()); // bigint
                    cql_write_str(&mut res, "uid");
                    res.extend_from_slice(&0x000Cu16.to_be_bytes()); // uuid
                    cql_write_str(&mut res, "tags");
                    res.extend_from_slice(&0x0020u16.to_be_bytes()); // list
                    res.extend_from_slice(&0x000Du16.to_be_bytes()); // varchar

                    res.extend_from_slice(&1i32.to_be_bytes()); // 1 row per page
                    let id_val: i64 = if has_paging {
                        9_007_199_254_740_995
                    } else {
                        9_007_199_254_740_993
                    };
                    cql_write_bytes(&mut res, Some(&id_val.to_be_bytes()));
                    let uuid_bytes: [u8; 16] = [
                        0x55, 0x0e, 0x84, 0x00, 0xe2, 0x9b, 0x41, 0xd4, 0xa7, 0x16, 0x44, 0x66,
                        0x55, 0x44, 0x00, 0x00,
                    ];
                    cql_write_bytes(&mut res, Some(&uuid_bytes));
                    let mut list_raw = Vec::new();
                    list_raw.extend_from_slice(&1i32.to_be_bytes());
                    cql_write_bytes(&mut list_raw, Some(if has_paging { b"p2" } else { b"p1" }));
                    cql_write_bytes(&mut res, Some(&list_raw));
                }
                write_cql_resp(&mut sock, stream_id, OP_RESULT, &res).await;
            }
        }
    });

    let driver = CassandraDriver::connect(
        CassandraConnectOptions {
            host: "127.0.0.1".to_string(),
            port,
            keyspace: Some("app_ks".to_string()),
            username: Some("cass_user".to_string()),
            password: Some(SecretString::new("cass_pass")),
            consistency: Some("LOCAL_ONE".to_string()),
            read_only: true,
            tls: TlsConfig::default(),
            spill_dir: Some(dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(5)),
        },
        None,
    )
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Cassandra);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();
    assert_eq!(rel.dialect(), SqlDialect::Cql);

    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.server_version.unwrap().contains("5.0.2"));

    // Read-Only blocks BEGIN BATCH
    let ro_err = rel
        .execute_query(
            &ctx,
            "BEGIN BATCH INSERT INTO events(event_id) VALUES (1); APPLY BATCH;",
        )
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Paginated 2-page CQL query -> Arrow IPC spill
    let outcome = rel
        .execute_query(&ctx, "SELECT event_id, uid, tags FROM app_ks.events")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };
    assert_eq!(handle.total_rows, 2);
    let ipc = handle.read_slice_ipc(0, 10).unwrap();
    let reader = StreamReader::try_new(Cursor::new(ipc), None).unwrap();
    let mut ids = Vec::new();
    let mut uuids = Vec::new();
    let mut tags = Vec::new();
    for b in reader {
        let batch = b.unwrap();
        let c0 = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let c1 = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        let c2 = batch
            .column(2)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            ids.push(c0.value(i));
            uuids.push(c1.value(i).to_string());
            tags.push(c2.value(i).to_string());
        }
    }
    assert_eq!(ids, vec![9_007_199_254_740_993, 9_007_199_254_740_995]);
    assert_eq!(uuids[0], "550e8400-e29b-41d4-a716-446655440000");
    assert_eq!(tags, vec!["[\"p1\"]", "[\"p2\"]"]);

    // Introspect, DDL & Table Info
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "app_ks");
    assert_eq!(schema.namespaces[0].tables[0].name, "events");
    assert!(schema.namespaces[0].tables[0].columns[0].is_primary_key);

    let ddl = rel
        .get_table_ddl(&ctx, Some("app_ks"), "events")
        .await
        .unwrap();
    assert!(ddl.contains("PRIMARY KEY (\"event_id\")"));

    let info = rel
        .get_table_info(&ctx, Some("app_ks"), "events")
        .await
        .unwrap();
    assert_eq!(info.exact_row_count, Some(2));
    assert_eq!(info.comment.as_deref(), Some("user events"));

    driver.disconnect().await.unwrap();
    server.abort();
}

async fn read_mock_tds_packet(sock: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut assembled = Vec::new();
    let mut ptype = 0u8;
    loop {
        let mut hdr = [0u8; 8];
        sock.read_exact(&mut hdr).await.ok()?;
        if ptype == 0 {
            ptype = hdr[0];
        }
        let status = hdr[1];
        let total = usize::from(u16::from_be_bytes([hdr[2], hdr[3]]));
        let plen = total.saturating_sub(8);
        let start = assembled.len();
        assembled.resize(start + plen, 0);
        if plen > 0 {
            sock.read_exact(&mut assembled[start..]).await.ok()?;
        }
        if (status & TDS_STATUS_EOM) != 0 {
            return Some((ptype, assembled));
        }
    }
}

async fn write_mock_tds_packet(sock: &mut TcpStream, ptype: u8, payload: &[u8]) {
    let total = (8 + payload.len()) as u16;
    let mut hdr = [0u8; 8];
    hdr[0] = ptype;
    hdr[1] = TDS_STATUS_EOM;
    hdr[2..4].copy_from_slice(&total.to_be_bytes());
    hdr[6] = 1;
    sock.write_all(&hdr).await.unwrap();
    sock.write_all(payload).await.unwrap();
}

fn push_tds_done(buf: &mut Vec<u8>, status: u16, row_count: u64) {
    buf.push(0xFD);
    buf.extend_from_slice(&status.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&row_count.to_le_bytes());
}

fn push_tds_b_varchar(buf: &mut Vec<u8>, s: &str) {
    let u16_bytes = encode_utf16le(s);
    buf.push((u16_bytes.len() / 2) as u8);
    buf.extend_from_slice(&u16_bytes);
}

#[tokio::test]
async fn mssql_e2e_tds74_prelogin_login7_xor_ro_intent_nbcrow_and_attention_cancel() {
    let dir = tempdir().unwrap();

    // Verify MS-TDS password nibble-swap XOR 0xA5 obfuscation reversibility
    let obf = obfuscate_tds_password("P@ss123");
    assert_eq!(obf.len(), "P@ss123".len() * 2);
    let mut decoded_bytes = Vec::new();
    for &b in obf.iter() {
        let x = b ^ 0xA5;
        decoded_bytes.push(x.rotate_right(4));
    }
    assert_eq!(decoded_bytes, encode_utf16le("P@ss123"));

    let saw_attention = Arc::new(Mutex::new(false));
    let saw_attention_srv = Arc::clone(&saw_attention);
    let saw_ro_intent = Arc::new(Mutex::new(false));
    let saw_ro_intent_srv = Arc::clone(&saw_ro_intent);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        while let Some((ptype, payload)) = read_mock_tds_packet(&mut sock).await {
            if ptype == TDS_PACKET_PRELOGIN {
                // Reply ENCRYPT_NOT_SUP
                let resp = [0x01, 0x00, 0x06, 0x00, 0x01, 0xFF, PRELOGIN_ENCRYPT_NOT_SUP];
                write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &resp).await;
            } else if ptype == TDS_PACKET_LOGIN7 {
                // Assert ReadOnlyIntent bit (0x20) in TypeFlags (byte 26), NOT OptionFlags3 (byte 27)
                let type_flags = payload[26];
                let opt3 = payload[27];
                assert_eq!(
                    opt3 & 0x20,
                    0,
                    "fReadOnlyIntent must not be in OptionFlags3"
                );
                if (type_flags & 0x20) != 0 {
                    *saw_ro_intent_srv.lock().unwrap() = true;
                }
                let mut tokens = Vec::new();
                // LOGINACK (0xAD)
                let mut ack = vec![0x01]; // SQL_DFLT
                ack.extend_from_slice(&[0x74, 0x00, 0x00, 0x04]); // TDS 7.4
                push_tds_b_varchar(&mut ack, "Microsoft SQL Server");
                ack.extend_from_slice(&[16, 0, 0x04, 0x00]); // 16.0.1024
                tokens.push(0xAD);
                tokens.extend_from_slice(&(ack.len() as u16).to_le_bytes());
                tokens.extend_from_slice(&ack);
                push_tds_done(&mut tokens, 0, 0);
                write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &tokens).await;
            } else if ptype == TDS_PACKET_SQL_BATCH {
                // Skip 22-byte ALL_HEADERS
                let sql_utf16 = &payload[22..];
                let units: Vec<u16> = sql_utf16
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let sql = String::from_utf16_lossy(&units);

                if sql.contains("WAITFOR DELAY") {
                    // Wait for client ATTENTION (0x06) packet and acknowledge with DONE_ATTN!
                    if let Some((attn_type, _)) = read_mock_tds_packet(&mut sock).await {
                        if attn_type == TDS_PACKET_ATTENTION {
                            *saw_attention_srv.lock().unwrap() = true;
                            let mut ack = Vec::new();
                            push_tds_done(&mut ack, DONE_ATTN, 0);
                            write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &ack).await;
                        }
                    }
                    continue;
                }

                // Emit COLMETADATA (3 cols: INT4, BIGINT/INTN(8), NVARCHAR(MAX) PLP) + ROW + NBCROW + DONE
                let mut tokens = vec![0x81]; // COLMETADATA
                tokens.extend_from_slice(&3u16.to_le_bytes());
                // Col 0: id (INT4 0x38)
                tokens.extend_from_slice(&0u32.to_le_bytes());
                tokens.extend_from_slice(&0u16.to_le_bytes());
                tokens.push(0x38);
                push_tds_b_varchar(&mut tokens, "id");
                // Col 1: big_val (INTN 0x26 max=8)
                tokens.extend_from_slice(&0u32.to_le_bytes());
                tokens.extend_from_slice(&1u16.to_le_bytes());
                tokens.push(0x26);
                tokens.push(8);
                push_tds_b_varchar(&mut tokens, "big_val");
                // Col 2: note (NVARCHAR(MAX) 0xE7 max=0xFFFF)
                tokens.extend_from_slice(&0u32.to_le_bytes());
                tokens.extend_from_slice(&1u16.to_le_bytes());
                tokens.push(0xE7);
                tokens.extend_from_slice(&0xFFFFu16.to_le_bytes());
                tokens.extend_from_slice(&[0u8; 5]); // collation
                push_tds_b_varchar(&mut tokens, "note");

                // Row 0 (ROW 0xD1): (1, 9007199254740993, "hello-tds")
                tokens.push(0xD1);
                tokens.extend_from_slice(&1i32.to_le_bytes());
                tokens.push(8);
                tokens.extend_from_slice(&9_007_199_254_740_993_i64.to_le_bytes());
                let note_bytes = encode_utf16le("hello-tds");
                tokens.extend_from_slice(&(note_bytes.len() as u64).to_le_bytes());
                tokens.extend_from_slice(&(note_bytes.len() as u32).to_le_bytes());
                tokens.extend_from_slice(&note_bytes);
                tokens.extend_from_slice(&0u32.to_le_bytes()); // PLP terminator

                // Row 1 (NBCROW 0xD2): (2, NULL, NULL) -> bitmap 0b0000_0110 (cols 1 & 2 NULL)
                tokens.push(0xD2);
                tokens.push(0b0000_0110);
                tokens.extend_from_slice(&2i32.to_le_bytes());

                push_tds_done(&mut tokens, DONE_COUNT, 2);
                write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &tokens).await;
            }
        }
    });

    let driver = Arc::new(
        MssqlDriver::connect(
            MssqlConnectOptions {
                host: "127.0.0.1".to_string(),
                port,
                database: "master".to_string(),
                username: "sa".to_string(),
                password: Some(SecretString::new("P@ss123")),
                access_token: None,
                read_only: true,
                tls: TlsConfig::default(),
                tls_strict_tds8: false,
                spill_dir: Some(dir.path().to_path_buf()),
                connect_timeout: Some(Duration::from_secs(5)),
            },
            None,
        )
        .await
        .unwrap(),
    );

    assert!(*saw_ro_intent.lock().unwrap());
    assert_eq!(driver.engine_id(), EngineId::SqlServer);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();
    assert_eq!(rel.dialect(), SqlDialect::TSql);

    // Read-Only blocks writes
    let ro_err = rel
        .execute_query(&ctx, "DELETE FROM dbo.orders WHERE id = 1")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Execute SELECT decoding ROW + NBCROW + PLP NVARCHAR(MAX) -> Arrow IPC
    let outcome = rel
        .execute_query(&ctx, "SELECT id, big_val, note FROM dbo.orders")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };
    assert_eq!(handle.total_rows, 2);
    let ipc = handle.read_slice_ipc(0, 10).unwrap();
    let mut reader = StreamReader::try_new(Cursor::new(ipc), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    let c0 = batch
        .column(0)
        .as_any()
        .downcast_ref::<Int32Array>()
        .unwrap();
    let c1 = batch
        .column(1)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    let c2 = batch
        .column(2)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(c0.value(0), 1);
    assert_eq!(c1.value(0), 9_007_199_254_740_993);
    assert_eq!(c2.value(0), "hello-tds");
    assert_eq!(c0.value(1), 2);
    assert!(c1.is_null(1));
    assert!(c2.is_null(1));

    // Native TDS ATTENTION (0x06) cancellation
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let tok = cancel_ctx.cancel.clone();
    let drv_clone = Arc::clone(&driver);
    let slow = tokio::spawn(async move {
        drv_clone
            .relational()
            .unwrap()
            .execute_query(&cancel_ctx, "SELECT 1 /* WAITFOR DELAY */")
            .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    tok.cancel();
    let res = tokio::time::timeout(Duration::from_secs(3), slow)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, Err(CairnError::Cancelled)));
    assert!(*saw_attention.lock().unwrap());

    driver.disconnect().await.unwrap();
    server.abort();
}

#[test]
fn pg_flavor_detection_and_all_connect_options_redact_secrets_in_debug() {
    assert_eq!(
        detect_pg_flavor(
            EngineId::Postgres,
            "CockroachDB CCL v24.1.0 (x86_64-pc-linux-gnu)"
        ),
        PgFlavor::CockroachDb
    );
    assert_eq!(
        detect_pg_flavor(
            EngineId::Postgres,
            "PostgreSQL 8.0.2 on i686-pc-linux-gnu, Amazon Redshift 1.0.70000"
        ),
        PgFlavor::Redshift
    );
    assert_eq!(
        detect_pg_flavor(EngineId::Postgres, "PostgreSQL 17.2"),
        PgFlavor::Postgres
    );

    let secret_marker = "ULTRA_SECRET_DO_NOT_LOG_987654";
    let pg = PostgresConnectOptions {
        engine: EngineId::CockroachDb,
        host: "db.internal".to_string(),
        port: 26257,
        database: "defaultdb".to_string(),
        username: "root".to_string(),
        password: Some(SecretString::new(secret_marker)),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
    };
    let my = MysqlConnectOptions {
        engine: EngineId::Mysql,
        host: "mysql.internal".to_string(),
        port: 3306,
        database: None,
        username: "root".to_string(),
        password: Some(SecretString::new(secret_marker)),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
    };
    let ch = ClickHouseConnectOptions {
        host: "ch.internal".to_string(),
        port: 8443,
        database: None,
        username: "default".to_string(),
        password: Some(SecretString::new(secret_marker)),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
        io_timeout: None,
    };
    let bq = BigQueryConnectOptions {
        project_id: "proj".to_string(),
        dataset: None,
        location: None,
        access_token: Some(SecretString::new(secret_marker)),
        endpoint_url: None,
        maximum_bytes_billed: None,
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
        io_timeout: None,
    };
    let ls = LibsqlConnectOptions {
        url: "libsql://demo.turso.io".to_string(),
        auth_token: Some(SecretString::new(secret_marker)),
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
        io_timeout: None,
    };
    let ca = CassandraConnectOptions {
        host: "cass.internal".to_string(),
        port: 9042,
        keyspace: None,
        username: Some("cass".to_string()),
        password: Some(SecretString::new(secret_marker)),
        consistency: None,
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
    };
    let ms = MssqlConnectOptions {
        host: "sql.internal".to_string(),
        port: 1433,
        database: "master".to_string(),
        username: "sa".to_string(),
        password: Some(SecretString::new(secret_marker)),
        access_token: Some(SecretString::new(secret_marker)),
        read_only: true,
        tls: TlsConfig::default(),
        tls_strict_tds8: false,
        spill_dir: None,
        connect_timeout: None,
    };
    let ssh = SshTunnelConfig {
        ssh_host: "bastion.internal".to_string(),
        ssh_port: 22,
        username: "ops".to_string(),
        auth: SshAuth::Password(SecretString::new(secret_marker)),
        target_host: "db.internal".to_string(),
        target_port: 5432,
        connect_timeout: Duration::from_secs(10),
    };

    for dbg in [
        format!("{pg:?}"),
        format!("{my:?}"),
        format!("{ch:?}"),
        format!("{bq:?}"),
        format!("{ls:?}"),
        format!("{ca:?}"),
        format!("{ms:?}"),
        format!("{ssh:?}"),
    ] {
        assert!(dbg.contains("[REDACTED]"), "missing [REDACTED] in: {dbg}");
        assert!(
            !dbg.contains(secret_marker),
            "secret leaked in Debug output: {dbg}"
        );
    }
}

#[tokio::test]
async fn round5_security_utf8_mssql_cassandra_clickhouse_pg_and_ssh_regressions() {
    // 1. Cross-driver UTF-8 explain prefix stripper must never panic on multi-byte SQL
    assert_eq!(
        cairn_drivers_sql::strip_leading_explain_prefix("-- 日本語\nSELECT 1"),
        "-- 日本語\nSELECT 1"
    );
    assert_eq!(
        cairn_drivers_sql::strip_leading_explain_prefix("EXPLAIN 日本語"),
        "日本語"
    );

    // 2. MSSQL LOGIN7 fReadOnlyIntent in header[26], semicolon-free T-SQL RO, odd-byte UTF-16LE
    let login7 = cairn_drivers_sql::mssql::wire::encode_login7(
        &cairn_drivers_sql::mssql::wire::Login7Params {
            host: "127.0.0.1",
            database: "master",
            username: "sa",
            password: None,
            access_token: None,
            read_only_intent: true,
        },
    )
    .unwrap();
    assert_ne!(login7[26] & 0x20, 0);
    assert_eq!(login7[27] & 0x20, 0);

    assert!(!cairn_drivers_sql::is_tsql_read_only_safe(
        "SELECT 1\nDROP TABLE users"
    ));
    assert!(!cairn_drivers_sql::is_tsql_read_only_safe(
        "SELECT * INTO leaked FROM users"
    ));
    assert!(!cairn_drivers_sql::is_tsql_read_only_safe(
        "SELECT 1 EXEC xp_cmdshell 'whoami'"
    ));
    assert!(cairn_drivers_sql::is_tsql_read_only_safe(
        "SELECT id FROM orders ORDER BY id OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY"
    ));
    assert!(cairn_drivers_sql::mssql::wire::decode_utf16le_checked(&[0x41, 0x00, 0x42]).is_err());

    // 3. MSSQL explain_structured MUST propagate SET SHOWPLAN_XML ON error and NEVER run target SQL
    let saw_raw_sql = Arc::new(Mutex::new(false));
    let saw_raw_sql_srv = Arc::clone(&saw_raw_sql);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        while let Some((ptype, payload)) = read_mock_tds_packet(&mut sock).await {
            if ptype == TDS_PACKET_PRELOGIN {
                let resp = [0x01, 0x00, 0x06, 0x00, 0x01, 0xFF, PRELOGIN_ENCRYPT_NOT_SUP];
                write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &resp).await;
            } else if ptype == TDS_PACKET_LOGIN7 {
                let mut tokens = Vec::new();
                push_tds_done(&mut tokens, 0, 0);
                write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &tokens).await;
            } else if ptype == TDS_PACKET_SQL_BATCH {
                let sql_utf16 = &payload[22..];
                let units: Vec<u16> = sql_utf16
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let sql = String::from_utf16_lossy(&units);
                if sql.contains("SHOWPLAN_XML ON") {
                    // Return TDS ERROR token (class 14 = permission denied)
                    let mut err_body = Vec::new();
                    err_body.extend_from_slice(&262i32.to_le_bytes());
                    err_body.push(1); // state
                    err_body.push(14); // class >= 11 (fatal)
                    let msg_u16 = encode_utf16le("SHOWPLAN permission denied");
                    err_body.extend_from_slice(&((msg_u16.len() / 2) as u16).to_le_bytes());
                    err_body.extend_from_slice(&msg_u16);
                    push_tds_b_varchar(&mut err_body, "mock-srv");
                    push_tds_b_varchar(&mut err_body, "");
                    err_body.extend_from_slice(&1i32.to_le_bytes());
                    let mut tokens = vec![0xAA];
                    tokens.extend_from_slice(&(err_body.len() as u16).to_le_bytes());
                    tokens.extend_from_slice(&err_body);
                    push_tds_done(&mut tokens, 0, 0);
                    write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &tokens).await;
                } else {
                    *saw_raw_sql_srv.lock().unwrap() = true;
                    let mut tokens = Vec::new();
                    push_tds_done(&mut tokens, 0, 0);
                    write_mock_tds_packet(&mut sock, TDS_PACKET_TABULAR_RESULT, &tokens).await;
                }
            }
        }
    });

    let dir = tempdir().unwrap();
    let ms_drv = MssqlDriver::connect(
        MssqlConnectOptions {
            host: "127.0.0.1".to_string(),
            port,
            database: "master".to_string(),
            username: "sa".to_string(),
            password: Some(SecretString::new("pw")),
            access_token: None,
            read_only: false,
            tls: TlsConfig::default(),
            tls_strict_tds8: false,
            spill_dir: Some(dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(5)),
        },
        None,
    )
    .await
    .unwrap();
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let err = ms_drv
        .relational()
        .unwrap()
        .explain_structured(&ctx, "DROP TABLE users", false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("SHOWPLAN permission denied"));
    assert!(
        !*saw_raw_sql.lock().unwrap(),
        "raw SQL must NEVER execute when SET SHOWPLAN_XML ON fails"
    );
    ms_drv.disconnect().await.unwrap();
    server.abort();

    // 4. Cassandra WARNING (0x08) + TRACING (0x02) frame stripping, COMPRESSION rejection & USE RO bypass
    assert!(!is_cql_read_only_safe("USE app_ks; DROP TABLE users;"));
    assert!(is_cql_read_only_safe("USE app_ks; SELECT * FROM events;"));

    let mut flagged_body = Vec::new();
    flagged_body.extend_from_slice(&[0x11u8; 16]); // TRACING UUID
    flagged_body.extend_from_slice(&1u16.to_be_bytes()); // 1 warning
    cql_write_str(
        &mut flagged_body,
        "Aggregation query used without partition key",
    );
    flagged_body.extend_from_slice(&1i32.to_be_bytes()); // RESULT kind = Void
    let mut raw_frame = vec![
        0x84, // response v4
        cairn_drivers_sql::cassandra::wire::CQL_FLAG_TRACING
            | cairn_drivers_sql::cassandra::wire::CQL_FLAG_WARNING,
    ];
    raw_frame.extend_from_slice(&1i16.to_be_bytes());
    raw_frame.push(OP_RESULT);
    raw_frame.extend_from_slice(&(flagged_body.len() as u32).to_be_bytes());
    raw_frame.extend_from_slice(&flagged_body);
    let mut cur = Cursor::new(raw_frame);
    let parsed_frame = cairn_drivers_sql::cassandra::wire::read_cql_frame(&mut cur)
        .await
        .unwrap();
    assert!(matches!(
        cairn_drivers_sql::cassandra::wire::decode_result_body(&parsed_frame.body).unwrap(),
        cairn_drivers_sql::cassandra::wire::CqlResult::Void
    ));

    // Compressed frame MUST be rejected
    let comp_frame = [0x84u8, 0x01, 0x00, 0x01, OP_RESULT, 0, 0, 0, 0];
    assert!(
        cairn_drivers_sql::cassandra::wire::read_cql_frame(&mut Cursor::new(comp_frame))
            .await
            .is_err()
    );
    // Varint > 512 bytes MUST be rejected
    assert!(cairn_drivers_sql::cassandra::wire::decode_cql_varint(&[1u8; 513]).is_err());

    // 5. ClickHouse backtick + backslash escaping & NUL byte rejection
    let quoted = cairn_drivers_sql::clickhouse::quote_ch_ident(r"ns\`; DROP TABLE x --").unwrap();
    assert_eq!(quoted, r"`ns\\\`; DROP TABLE x --`");
    assert!(cairn_drivers_sql::clickhouse::quote_ch_ident("bad\0ident").is_err());

    // 6. SSH IPv6 host_port_key bracketing & bracket stripping
    assert_eq!(cairn_drivers_sql::strip_ipv6_brackets("[::1]"), "::1");
    assert_eq!(cairn_drivers_sql::format_host_port("::1", 22), "[::1]:22");
    assert_eq!(cairn_drivers_sql::format_host_port("[::1]", 22), "[::1]:22");
    let ipv6_ssh = SshTunnelConfig {
        ssh_host: "::1".to_string(),
        ssh_port: 2222,
        username: "ops".to_string(),
        auth: SshAuth::Password(SecretString::new("pw")),
        target_host: "[::1]".to_string(),
        target_port: 5432,
        connect_timeout: Duration::from_secs(5),
    };
    assert_eq!(ipv6_ssh.host_port_key(), "[::1]:2222");
}
