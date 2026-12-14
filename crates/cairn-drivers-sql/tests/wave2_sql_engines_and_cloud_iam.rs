#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arrow_array::{Array, BinaryArray, BooleanArray, Float64Array, Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use cairn_core::{
    AwsCredentials, CairnError, CloudAuthConfig, CloudAuthMode, CloudProvider, CloudTokenCache,
    ConnectionConfig, CredentialKind, CredentialProvider, DataSourceDriver, EngineId,
    EnvironmentTag, ExecutionContext, MemoryCredentialProvider, RelationalDriver,
    RelationalExecutionOutcome, SecretString, SqlDialect,
};
use cairn_drivers_sql::{
    build_duckdb_cli_args, build_snowflake_keypair_jwt, derive_rsa_public_key_fp_sha256,
    duckdb_json_rows_to_arrow, infer_aws_region_from_rds_host, normalize_snowflake_jwt_account,
    parse_duckdb_json_rows, AthenaConnectOptions, AthenaDriver, BigQueryConnectOptions,
    CloudIamRuntimeOptions, DuckDbConnectOptions, DuckDbDriver, MssqlConnectOptions,
    MysqlConnectOptions, OracleAuth, OracleConnectOptions, OracleDriver, PostgresConnectOptions,
    SnowflakeAuth, SnowflakeConnectOptions, SnowflakeDriver, TlsConfig,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Synthetic throwaway RSA-2048 PKCS#8 key generated strictly for offline JWT unit tests.
const TEST_RSA_2048_PKCS8_B64: &str = concat!(
    "MIIEugIBADANBgkqhkiG9w0BAQEFAASCBKQwggSgAgEAAoIBAQC2+uziuyrul9tEmoLSl+yGOsjn1UlIm3wBC9YSL2YYUqPK",
    "GyJUwiGsROD3PS/gv7Al92KHwEVnZNk0Lc6+FYgfQW7UY3iwMMbiYQhbSwLn2TUpfDSQsivi9HC35JRapXAkygVrjiXU/VkX",
    "MSK11SAdlaFnwTgM69hdm91yQQBXo31yArT28toRgOiPqS2rrsCSM1ISMFQ82lk4sNbe2nVUMTHNew6+7c9t4xLS1GAC7Bah",
    "NBES083Nau1o3bp50t181xPM7Ibm6PYgTk1es8q21M4Ggl1GqRyIgSM5fBDxXsciFNJSBt5gbmlPDxouHGg9x/qRoE8G6fMP",
    "dIwlsSvvAgMBAAECgf8FjP9GHSuu7LOc5FaS/bhXtjGCJnjk4vhPZAvvi1+sl8WCMZYEE4SzyQxZ8IWkxNe6cIFB8AbR5mjC",
    "A/Ta5RxmNb+MN1JQCztdeloHHheBf45BJPYrOrEh11BbMVyy1GK8dyzV6kkwq2X+u0IYbGF/zui+2or+c+sVl5AXB+mQT/l0",
    "9nWMttDLyd0KL6JO/gPX1exA7LJ1D0g0XuH7E3nb0BirHtwoRaUnhHkH+eEKCsdX/d8pACoMIzfCAd1u9WOjaLpkVmiHqEj5",
    "BQ7qEIspGjFqKdN0VWc2DOwqZ9w2BY0WUgILSc5w9/OEJyrhQFKFzXb9W8kmjovETGZsKJkCgYEA5FFQXm8s5/rj+r4tKjQ/",
    "fw3xXC5M6KDJ5Sr4M8wHlzs/A448i2dPr0xxUKOOjLJSc7gzUpOZrz2mG64kzZ4SWBajWzkMsE+qj28i8cM6m8SxlVBNcpb3",
    "DrN8sdJ1yyHcpKJYTDIi1oSWNxrBu4cc9nqJkyycjiBceIbasMHq5nsCgYEAzSplHzgqjqtIvd5Msa4UxSvBNoZGTSX8SItw",
    "Fmdy3ff+3sa+MqgMlTNIUfbLF8s6WF2wjj+TFRPTJ6XewB2r0bxzp1OwVT+FCy490EnGWOjQ0HZMxK0j+YHanuqJjP9Mwr/m",
    "knG6Rz52cK3ZYh5T4/my8IRfHHsr7IWDf1E6MB0CgYB6ZzmeFx5NFA2rPM+745zzAceW8t+ai7ERolLEeirLoiCrSFMfLXjj",
    "8yiA4d6ngWaA0Yz6RVVMRNHL3zWt4oPVI/XaDyDFWUCIez2RvWerYO0PrqiGuXakNAey0bEDARloTfzmhK52sUhTLI4Wel5F",
    "qfYdp/oanDDXEP0nbB8CBwKBgEIitnI34tAWut4puMNWAHAGyMPQyPy5j/e6qykts8OF2+zoWAtwTI4T9+4kBhfndSljGjTg",
    "nYMf3uNa/tEjP23et9Fqkt8IGNUf1OE9xuiGNDneyKRlw8D8cQLlS+3dplrpDWSLsKaipf9wqzCL4jMNHPeXVCmUMvaNm3QB",
    "NSapAoGAHqtjD/ni2r5yAWz1lfpmPdgeLkKuM6t+wOrO2Vys42qsna9EPlQPiOEPKlXKM6gSzNvCUmMgV/nuELLMUgHeasPg",
    "NAxaiMg16CqF7VTb1ZQYkTbaVvDHbozWQ8RtNWDGI/ZsQjPPe7B4TOXDM1zhsrzMJnpz+462U56sDn+/E0w="
);

fn test_rsa_pem() -> SecretString {
    SecretString::new(format!(
        "-----BEGIN {}-----\n{}\n-----END {}-----\n",
        "PRIVATE KEY", TEST_RSA_2048_PKCS8_B64, "PRIVATE KEY"
    ))
}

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

async fn write_http_response(sock: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
}

fn read_ipc_batches(ipc_bytes: &[u8]) -> Vec<arrow_array::RecordBatch> {
    let reader = StreamReader::try_new(Cursor::new(ipc_bytes), None).unwrap();
    reader.collect::<Result<Vec<_>, _>>().unwrap()
}

fn test_ctx(read_only: bool) -> ExecutionContext {
    ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, read_only)
}

// ===========================================================================
// 1. DuckDB Tests (CLI arg builder, JSON->Arrow, missing CLI, HTTP E2E)
// ===========================================================================

#[test]
fn duckdb_cli_arg_builder_readonly_and_injection_guards() {
    let ro_file = build_duckdb_cli_args("/data/analytics.duckdb", true, "SELECT 1").unwrap();
    assert_eq!(
        ro_file,
        vec![
            "-readonly",
            "-json",
            "/data/analytics.duckdb",
            "-c",
            "SELECT 1"
        ]
    );

    let rw_file = build_duckdb_cli_args("/data/analytics.duckdb", false, "SELECT 1").unwrap();
    assert_eq!(
        rw_file,
        vec!["-json", "/data/analytics.duckdb", "-c", "SELECT 1"]
    );

    // :memory: omits -readonly because DuckDB CLI rejects -readonly on :memory:
    let ro_mem = build_duckdb_cli_args(":memory:", true, "SELECT 1").unwrap();
    assert_eq!(ro_mem, vec!["-json", ":memory:", "-c", "SELECT 1"]);

    // Reject option injection and NUL bytes
    assert!(build_duckdb_cli_args("-init", false, "SELECT 1").is_err());
    assert!(build_duckdb_cli_args("db\0.duckdb", false, "SELECT 1").is_err());
    assert!(build_duckdb_cli_args(":memory:", false, "SELECT '\0'").is_err());
}

#[test]
fn duckdb_json_to_arrow_preserves_int64_float64_bool_utf8_and_nulls() {
    let raw = r#"[
        {"id": 1, "score": 9.5, "active": true, "name": "alice", "mixed": 10},
        {"id": 2, "score": 8, "active": false, "name": null, "mixed": 10.25}
    ]"#;
    let rows = parse_duckdb_json_rows(raw).unwrap();
    assert_eq!(rows.len(), 2);

    let (_schema, cols, batch) = duckdb_json_rows_to_arrow(&rows).unwrap();
    assert_eq!(cols.len(), 5);
    assert_eq!(batch.num_rows(), 2);

    let id_idx = batch.schema().index_of("id").unwrap();
    let score_idx = batch.schema().index_of("score").unwrap();
    let active_idx = batch.schema().index_of("active").unwrap();
    let name_idx = batch.schema().index_of("name").unwrap();
    let mixed_idx = batch.schema().index_of("mixed").unwrap();

    let ids = batch
        .column(id_idx)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    assert_eq!(ids.value(0), 1);
    assert_eq!(ids.value(1), 2);

    let scores = batch
        .column(score_idx)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap();
    assert!((scores.value(0) - 9.5).abs() < 1e-9);
    assert!((scores.value(1) - 8.0).abs() < 1e-9);

    let actives = batch
        .column(active_idx)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap();
    assert!(actives.value(0));
    assert!(!actives.value(1));

    let names = batch
        .column(name_idx)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(names.value(0), "alice");
    assert!(names.is_null(1));

    let mixed = batch
        .column(mixed_idx)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap();
    assert!((mixed.value(0) - 10.0).abs() < 1e-9);
    assert!((mixed.value(1) - 10.25).abs() < 1e-9);
}

#[tokio::test]
async fn duckdb_missing_cli_returns_actionable_error() {
    let err = DuckDbDriver::connect(DuckDbConnectOptions {
        file_path: Some(":memory:".to_string()),
        cli_path: Some("nonexistent_duckdb_binary_xyz_999".to_string()),
        ..Default::default()
    })
    .await
    .err()
    .unwrap();
    let msg = err.to_string();
    assert!(msg.contains("not found on PATH"), "unexpected error: {msg}");
    assert!(msg.contains("duckdb.org"), "expected install hint: {msg}");
}

#[tokio::test]
async fn duckdb_http_endpoint_e2e_query_introspect_explain_readonly_and_airgap() {
    let dir = tempdir().unwrap();

    // Air-Gap blocks non-loopback DuckDB HTTP endpoint
    let airgap_err = DuckDbDriver::connect(DuckDbConnectOptions {
        endpoint_url: Some("https://duckdb.example.com/sql".to_string()),
        air_gapped: true,
        ..Default::default()
    })
    .await
    .err()
    .unwrap();
    assert!(matches!(airgap_err, CairnError::PolicyDenied(_)));

    // Plaintext HTTP + bearer token to non-loopback host rejected
    let leak_err = DuckDbDriver::connect(DuckDbConnectOptions {
        endpoint_url: Some("http://duckdb.example.com/sql".to_string()),
        auth_token: Some(SecretString::new("duck-secret-tok")),
        ..Default::default()
    })
    .await
    .err()
    .unwrap();
    assert!(matches!(leak_err, CairnError::Tls(_)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_ro_headers = Arc::new(Mutex::new(Vec::<bool>::new()));
    let seen_ro_bg = Arc::clone(&seen_ro_headers);

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let ro_log = Arc::clone(&seen_ro_bg);
            tokio::spawn(async move {
                let Some((_method, _path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                assert!(headers.contains("Authorization: Bearer duck-local-token"));
                let has_ro = headers.contains("X-DuckDB-Read-Only: true");
                ro_log.lock().unwrap().push(has_ro);

                let sql = body.trim();
                if sql.contains("version()") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"[{"version":"v1.1.3"}]"#,
                    )
                    .await;
                } else if sql.contains("information_schema.tables") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"[{"table_schema":"main","table_name":"events","table_type":"BASE TABLE"}]"#,
                    )
                    .await;
                } else if sql.contains("information_schema.columns") {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"[{"table_schema":"main","table_name":"events","column_name":"id","data_type":"BIGINT","is_nullable":"NO","column_default":null}]"#,
                    )
                    .await;
                } else if sql.starts_with("EXPLAIN (FORMAT JSON)") {
                    let plan_json = r#"{"operator_type":"SEQ_SCAN","extra_info":{"Table":"events","Estimated Cardinality":"15000"},"children":[]}"#;
                    let resp = serde_json::json!([{"explain_value": plan_json}]).to_string();
                    write_http_response(&mut sock, 200, "application/json", &resp).await;
                } else {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"[{"id":42,"ratio":3.5,"ok":true,"label":"duck"}]"#,
                    )
                    .await;
                }
            });
        }
    });

    let driver = DuckDbDriver::connect(DuckDbConnectOptions {
        file_path: Some(format!("http://127.0.0.1:{port}/sql")),
        auth_token: Some(SecretString::new("duck-local-token")),
        read_only: true,
        air_gapped: true, // Loopback allowed even in Air-Gap mode!
        spill_dir: Some(dir.path().to_path_buf()),
        ..Default::default()
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::DuckDb);
    assert_eq!(driver.dialect(), SqlDialect::DuckDb);

    let ctx = test_ctx(true);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.server_version.unwrap().contains("v1.1.3"));

    // Read-Only blocks write SQL before sending
    let ro_err = driver
        .execute_query(&ctx, "INSERT INTO events VALUES (1)")
        .await
        .err()
        .unwrap();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // SELECT returns Arrow IPC batch with preserved types
    let outcome = driver
        .execute_query(&ctx, "SELECT id, ratio, ok, label FROM events")
        .await
        .unwrap();
    let RelationalExecutionOutcome::ResultSet {
        handle, columns, ..
    } = outcome
    else {
        panic!("expected ResultSet");
    };
    assert_eq!(columns.len(), 4);
    assert_eq!(handle.total_rows, 1);
    let ipc_bytes = handle.read_slice_ipc(0, 10).unwrap();
    let batches = read_ipc_batches(&ipc_bytes);
    let batch = &batches[0];
    let id_col = batch
        .column(batch.schema().index_of("id").unwrap())
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    assert_eq!(id_col.value(0), 42);

    // Schema introspection
    let schema = driver.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces.len(), 1);
    assert_eq!(schema.namespaces[0].name, "main");
    assert_eq!(schema.namespaces[0].tables[0].name, "events");
    assert_eq!(schema.namespaces[0].tables[0].columns[0].name, "id");

    // Structured EXPLAIN
    let explain = driver
        .explain_structured(&ctx, "SELECT * FROM events", false)
        .await
        .unwrap();
    assert_eq!(explain.engine, EngineId::DuckDb);
    assert_eq!(explain.root_nodes[0].node_type, "SEQ_SCAN");
    assert!(!explain.warnings.is_empty());

    assert!(seen_ro_headers.lock().unwrap().iter().any(|&v| v));
    driver.disconnect().await.unwrap();
    server.abort();
}

// ===========================================================================
// 2. Snowflake SQL REST v2 Tests (RS256 JWT, Sync 200, Async 202, Cancel, Partitions)
// ===========================================================================

#[test]
fn snowflake_keypair_jwt_derives_spki_fp_and_signs_rs256() {
    assert_eq!(
        normalize_snowflake_jwt_account("xy12345.us-east-1.snowflakecomputing.com"),
        "XY12345"
    );
    assert_eq!(
        normalize_snowflake_jwt_account("myorg-myacct"),
        "MYORG-MYACCT"
    );

    let pem = test_rsa_pem();
    let fp = derive_rsa_public_key_fp_sha256(&pem).unwrap();
    assert!(fp.starts_with("SHA256:"));
    assert!(fp.len() > 40);

    let jwt =
        build_snowflake_keypair_jwt("myorg-myacct", "alice", &pem, None, 1_700_000_000).unwrap();
    let parts: Vec<&str> = jwt.expose().split('.').collect();
    assert_eq!(parts.len(), 3);

    let header: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header["alg"], "RS256");
    assert_eq!(header["typ"], "JWT");

    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["sub"], "MYORG-MYACCT.ALICE");
    assert_eq!(claims["iss"], format!("MYORG-MYACCT.ALICE.{fp}"));
    assert_eq!(claims["iat"], 1_700_000_000);
    assert_eq!(claims["exp"], 1_700_003_540);
}

#[tokio::test]
async fn snowflake_e2e_sync_async_202_poll_partitions_cancel_introspect_and_readonly() {
    let dir = tempdir().unwrap();

    // Air-Gap blocks non-loopback Snowflake host
    let airgap_err = SnowflakeDriver::connect(SnowflakeConnectOptions {
        account: "myorg-myacct".to_string(),
        auth: SnowflakeAuth::BearerToken {
            token: SecretString::new("pat-tok"),
            token_type: None,
        },
        warehouse: None,
        database: None,
        schema: None,
        role: None,
        endpoint_url: None,
        read_only: false,
        air_gapped: true,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
        poll_interval: None,
    })
    .await
    .err()
    .unwrap();
    assert!(matches!(airgap_err, CairnError::PolicyDenied(_)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let async_polls = Arc::new(AtomicUsize::new(0));
    let seen_cancels = Arc::new(Mutex::new(Vec::<String>::new()));

    let polls_bg = Arc::clone(&async_polls);
    let cancels_bg = Arc::clone(&seen_cancels);

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let polls = Arc::clone(&polls_bg);
            let cancels = Arc::clone(&cancels_bg);
            tokio::spawn(async move {
                let Some((method, path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                assert!(headers.contains("X-Snowflake-Authorization-Token-Type: KEYPAIR_JWT"));
                assert!(headers.contains("Authorization: Bearer "));

                if method == "POST" && path.contains("/cancel") {
                    cancels.lock().unwrap().push(path);
                    write_http_response(&mut sock, 200, "application/json", r#"{"code":"090001"}"#)
                        .await;
                    return;
                }

                if method == "GET" && path.starts_with("/api/v2/statements/handle-async") {
                    let count = polls.fetch_add(1, Ordering::SeqCst);
                    if count == 0 {
                        write_http_response(
                            &mut sock,
                            202,
                            "application/json",
                            r#"{"statementHandle":"handle-async","code":"333334","message":"Asynchronous execution in progress"}"#,
                        )
                        .await;
                    } else {
                        let resp = serde_json::json!({
                            "statementHandle": "handle-async",
                            "resultSetMetaData": {
                                "numRows": 1,
                                "partitionInfo": [{"rowCount": 1}],
                                "rowType": [
                                    {"name": "VAL", "type": "fixed", "scale": 0, "precision": 10, "nullable": false}
                                ]
                            },
                            "data": [["99"]]
                        });
                        write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                            .await;
                    }
                    return;
                }

                if method == "GET" && path.starts_with("/api/v2/statements/handle-slow") {
                    write_http_response(
                        &mut sock,
                        202,
                        "application/json",
                        r#"{"statementHandle":"handle-slow","code":"333334"}"#,
                    )
                    .await;
                    return;
                }

                if method == "GET" && path.contains("handle-sync?partition=1") {
                    let resp = serde_json::json!({
                        "data": [["2", "2.75", "false", "4849", "bob"]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                    return;
                }

                let req_json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let sql = req_json["statement"].as_str().unwrap_or("");
                assert_eq!(req_json["warehouse"], "COMPUTE_WH");
                assert_eq!(req_json["database"], "ANALYTICS");
                assert_eq!(req_json["schema"], "PUBLIC");
                assert_eq!(req_json["role"], "ANALYST");

                if sql.contains("CURRENT_VERSION") {
                    let resp = serde_json::json!({
                        "statementHandle": "h-ver",
                        "resultSetMetaData": {"rowType": [{"name": "CURRENT_VERSION()", "type": "text"}]},
                        "data": [["8.42.0"]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("ASYNC_TEST") {
                    write_http_response(
                        &mut sock,
                        202,
                        "application/json",
                        r#"{"statementHandle":"handle-async","code":"333334"}"#,
                    )
                    .await;
                } else if sql.contains("CANCEL_ME") {
                    write_http_response(
                        &mut sock,
                        202,
                        "application/json",
                        r#"{"statementHandle":"handle-slow","code":"333334"}"#,
                    )
                    .await;
                } else if sql.contains("INFORMATION_SCHEMA.TABLES") {
                    let resp = serde_json::json!({
                        "statementHandle": "h-tbl",
                        "resultSetMetaData": {"rowType": [{"name": "TABLE_SCHEMA", "type": "text"}, {"name": "TABLE_NAME", "type": "text"}, {"name": "TABLE_TYPE", "type": "text"}]},
                        "data": [["PUBLIC", "ORDERS", "BASE TABLE"]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("INFORMATION_SCHEMA.COLUMNS") {
                    let resp = serde_json::json!({
                        "statementHandle": "h-col",
                        "resultSetMetaData": {"rowType": [{"name": "TABLE_SCHEMA", "type": "text"}, {"name": "TABLE_NAME", "type": "text"}, {"name": "COLUMN_NAME", "type": "text"}, {"name": "DATA_TYPE", "type": "text"}, {"name": "IS_NULLABLE", "type": "text"}, {"name": "COLUMN_DEFAULT", "type": "text"}]},
                        "data": [["PUBLIC", "ORDERS", "ID", "NUMBER", "NO", null]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.starts_with("EXPLAIN USING JSON") {
                    let sf_plan = r#"{"Operations":[[{"id":0,"operation":"Result","parentOperators":[]},{"id":1,"operation":"TableScan","objects":["ANALYTICS.PUBLIC.ORDERS"],"partitionsAssigned":4,"partitionsTotal":4,"parentOperators":[0]}]]}"#;
                    let resp = serde_json::json!({
                        "statementHandle": "h-exp",
                        "resultSetMetaData": {"rowType": [{"name": "content", "type": "text"}]},
                        "data": [[sf_plan]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else {
                    let resp = serde_json::json!({
                        "statementHandle": "handle-sync",
                        "resultSetMetaData": {
                            "numRows": 2,
                            "partitionInfo": [{"rowCount": 1}, {"rowCount": 1}],
                            "rowType": [
                                {"name": "ID", "type": "fixed", "scale": 0, "precision": 10, "nullable": false},
                                {"name": "AMOUNT", "type": "fixed", "scale": 2, "precision": 10, "nullable": true},
                                {"name": "PAID", "type": "boolean", "nullable": true},
                                {"name": "RAW", "type": "binary", "nullable": true},
                                {"name": "NAME", "type": "text", "nullable": true}
                            ]
                        },
                        "data": [["1", "12.50", "true", "4142", "alice"]]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                }
            });
        }
    });

    let driver = SnowflakeDriver::connect(SnowflakeConnectOptions {
        account: "myorg-myacct".to_string(),
        auth: SnowflakeAuth::KeyPairJwt {
            username: "analyst".to_string(),
            private_key_pem: test_rsa_pem(),
            public_key_fp_sha256: None,
        },
        warehouse: Some("COMPUTE_WH".to_string()),
        database: Some("ANALYTICS".to_string()),
        schema: Some("PUBLIC".to_string()),
        role: Some("ANALYST".to_string()),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        read_only: true,
        air_gapped: false,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
        poll_interval: Some(Duration::from_millis(20)),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Snowflake);
    assert_eq!(driver.dialect(), SqlDialect::Snowflake);

    let ctx = test_ctx(true);
    // Read-Only blocks DML
    let ro_err = driver
        .execute_query(&ctx, "DELETE FROM ORDERS WHERE ID = 1")
        .await
        .err()
        .unwrap();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Sync 200 + multi-partition fetch
    let outcome = driver
        .execute_query(&ctx, "SELECT ID, AMOUNT, PAID, RAW, NAME FROM ORDERS")
        .await
        .unwrap();
    let RelationalExecutionOutcome::ResultSet { handle, .. } = outcome else {
        panic!("expected ResultSet");
    };
    assert_eq!(handle.total_rows, 2);
    let ipc_bytes = handle.read_slice_ipc(0, 10).unwrap();
    let batches = read_ipc_batches(&ipc_bytes);
    let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total_rows, 2);
    let b0 = &batches[0];
    assert_eq!(
        b0.column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        1
    );
    assert!(
        (b0.column(1)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(0)
            - 12.50)
            .abs()
            < 1e-9
    );
    assert!(b0
        .column(2)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap()
        .value(0));
    assert_eq!(
        b0.column(3)
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap()
            .value(0),
        b"AB"
    );
    assert_eq!(
        b0.column(4)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0),
        "alice"
    );

    // Async 202 poll -> 200 OK
    let async_out = driver
        .execute_query(&ctx, "SELECT 99 AS VAL -- ASYNC_TEST")
        .await
        .unwrap();
    let RelationalExecutionOutcome::ResultSet {
        handle: async_h, ..
    } = async_out
    else {
        panic!("expected ResultSet");
    };
    assert_eq!(async_h.total_rows, 1);
    assert!(async_polls.load(Ordering::SeqCst) >= 2);

    // Cancel during 202 polling triggers POST /api/v2/statements/handle-slow/cancel
    let cancel_ctx = test_ctx(true);
    let cancel_tok = cancel_ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(45)).await;
        cancel_tok.cancel();
    });
    let cancel_res = driver
        .execute_query(&cancel_ctx, "SELECT 1 -- CANCEL_ME")
        .await;
    assert!(matches!(cancel_res, Err(CairnError::Cancelled)));
    assert!(seen_cancels
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.contains("handle-slow/cancel")));

    // Schema introspection + structured EXPLAIN
    let schema = driver.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "PUBLIC");
    assert_eq!(schema.namespaces[0].tables[0].name, "ORDERS");

    let explain = driver
        .explain_structured(&ctx, "SELECT * FROM ORDERS", false)
        .await
        .unwrap();
    assert_eq!(explain.engine, EngineId::Snowflake);
    assert!(!explain.warnings.is_empty());

    driver.disconnect().await.unwrap();
    server.abort();
}

// ===========================================================================
// 3. AWS Athena SigV4 JSON-RPC 1.1 Tests
// ===========================================================================

#[tokio::test]
async fn athena_e2e_sigv4_poll_paginated_results_cancel_metadata_readonly_and_airgap() {
    let dir = tempdir().unwrap();

    let creds = AwsCredentials {
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: Some(SecretString::new("mock-session-token")),
        expiration_epoch_secs: None,
    };

    // Air-Gap blocks non-loopback Athena endpoint
    let airgap_err = AthenaDriver::connect(AthenaConnectOptions {
        region: "us-west-2".to_string(),
        credentials: creds.clone(),
        catalog: None,
        database: Some("analytics".to_string()),
        workgroup: Some("primary".to_string()),
        output_location: Some("s3://my-bucket/out/".to_string()),
        endpoint_url: None,
        read_only: false,
        air_gapped: true,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
        poll_interval: None,
    })
    .await
    .err()
    .unwrap();
    assert!(matches!(airgap_err, CairnError::PolicyDenied(_)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let seen_stops = Arc::new(Mutex::new(Vec::<String>::new()));

    let poll_bg = Arc::clone(&poll_count);
    let stops_bg = Arc::clone(&seen_stops);

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let polls = Arc::clone(&poll_bg);
            let stops = Arc::clone(&stops_bg);
            tokio::spawn(async move {
                let Some((_method, _path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                // Verify AWS SigV4 signing headers for service "athena"
                assert!(headers.contains("AWS4-HMAC-SHA256"));
                assert!(headers.contains("/us-west-2/athena/aws4_request"));
                assert!(headers.contains("X-Amz-Security-Token: mock-session-token"));
                assert!(headers.contains("X-Amz-Content-Sha256:"));

                let target = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("x-amz-target")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                let req_json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();

                match target.as_str() {
                    "AmazonAthena.ListDatabases" => {
                        let resp = serde_json::json!({
                            "DatabaseList": [{"Name": "analytics"}, {"Name": "default"}]
                        });
                        write_http_response(
                            &mut sock,
                            200,
                            "application/x-amz-json-1.1",
                            &resp.to_string(),
                        )
                        .await;
                    }
                    "AmazonAthena.ListTableMetadata" => {
                        let resp = serde_json::json!({
                            "TableMetadataList": [{
                                "Name": "clicks",
                                "TableType": "EXTERNAL_TABLE",
                                "Columns": [
                                    {"Name": "event_id", "Type": "bigint"},
                                    {"Name": "url", "Type": "string"}
                                ],
                                "PartitionKeys": [
                                    {"Name": "dt", "Type": "string"}
                                ]
                            }]
                        });
                        write_http_response(
                            &mut sock,
                            200,
                            "application/x-amz-json-1.1",
                            &resp.to_string(),
                        )
                        .await;
                    }
                    "AmazonAthena.StartQueryExecution" => {
                        assert_eq!(req_json["WorkGroup"], "bi-wg");
                        assert_eq!(
                            req_json["QueryExecutionContext"]["Catalog"],
                            "AwsDataCatalog"
                        );
                        assert_eq!(req_json["QueryExecutionContext"]["Database"], "analytics");
                        assert_eq!(
                            req_json["ResultConfiguration"]["OutputLocation"],
                            "s3://my-bucket/out/"
                        );
                        let q = req_json["QueryString"].as_str().unwrap_or("");
                        let qid = if q.contains("CANCEL_ATHENA") {
                            "exec-cancel-1"
                        } else {
                            "exec-ok-1"
                        };
                        let resp = serde_json::json!({ "QueryExecutionId": qid });
                        write_http_response(
                            &mut sock,
                            200,
                            "application/x-amz-json-1.1",
                            &resp.to_string(),
                        )
                        .await;
                    }
                    "AmazonAthena.GetQueryExecution" => {
                        let qid = req_json["QueryExecutionId"].as_str().unwrap_or("");
                        let state = if qid == "exec-cancel-1" {
                            "RUNNING"
                        } else if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                            "QUEUED"
                        } else {
                            "SUCCEEDED"
                        };
                        let resp = serde_json::json!({
                            "QueryExecution": {
                                "QueryExecutionId": qid,
                                "Status": { "State": state }
                            }
                        });
                        write_http_response(
                            &mut sock,
                            200,
                            "application/x-amz-json-1.1",
                            &resp.to_string(),
                        )
                        .await;
                    }
                    "AmazonAthena.GetQueryResults" => {
                        let nt = req_json.get("NextToken").and_then(|v| v.as_str());
                        let resp = if nt.is_none() {
                            serde_json::json!({
                                "ResultSet": {
                                    "ResultSetMetadata": {
                                        "ColumnInfo": [
                                            {"Name": "event_id", "Type": "bigint", "Nullable": "NOT_NULL"},
                                            {"Name": "latency", "Type": "double", "Nullable": "NULLABLE"},
                                            {"Name": "ok", "Type": "boolean", "Nullable": "NULLABLE"},
                                            {"Name": "url", "Type": "varchar", "Nullable": "NULLABLE"}
                                        ]
                                    },
                                    "Rows": [
                                        {"Data": [{"VarCharValue":"event_id"},{"VarCharValue":"latency"},{"VarCharValue":"ok"},{"VarCharValue":"url"}]},
                                        {"Data": [{"VarCharValue":"101"},{"VarCharValue":"1.25"},{"VarCharValue":"true"},{"VarCharValue":"/home"}]}
                                    ]
                                },
                                "NextToken": "page-2"
                            })
                        } else {
                            serde_json::json!({
                                "ResultSet": {
                                    "Rows": [
                                        {"Data": [{"VarCharValue":"102"},{},{"VarCharValue":"false"},{"VarCharValue":"/docs"}]}
                                    ]
                                }
                            })
                        };
                        write_http_response(
                            &mut sock,
                            200,
                            "application/x-amz-json-1.1",
                            &resp.to_string(),
                        )
                        .await;
                    }
                    "AmazonAthena.StopQueryExecution" => {
                        if let Some(qid) = req_json["QueryExecutionId"].as_str() {
                            stops.lock().unwrap().push(qid.to_string());
                        }
                        write_http_response(&mut sock, 200, "application/x-amz-json-1.1", "{}")
                            .await;
                    }
                    other => panic!("unexpected Athena action: {other}"),
                }
            });
        }
    });

    let driver = AthenaDriver::connect(AthenaConnectOptions {
        region: "us-west-2".to_string(),
        credentials: creds,
        catalog: Some("AwsDataCatalog".to_string()),
        database: Some("analytics".to_string()),
        workgroup: Some("bi-wg".to_string()),
        output_location: Some("s3://my-bucket/out/".to_string()),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        read_only: true,
        air_gapped: false,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
        poll_interval: Some(Duration::from_millis(20)),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Athena);
    assert_eq!(driver.dialect(), SqlDialect::Athena);

    let ctx = test_ctx(true);
    // Read-Only guard blocks DROP TABLE
    let ro_err = driver
        .execute_query(&ctx, "DROP TABLE clicks")
        .await
        .err()
        .unwrap();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Paginated SELECT skips page-0 header row and preserves page-1 rows + nulls
    let outcome = driver
        .execute_query(&ctx, "SELECT event_id, latency, ok, url FROM clicks")
        .await
        .unwrap();
    let RelationalExecutionOutcome::ResultSet { handle, .. } = outcome else {
        panic!("expected ResultSet");
    };
    assert_eq!(handle.total_rows, 2);
    let ipc_bytes = handle.read_slice_ipc(0, 10).unwrap();
    let batches = read_ipc_batches(&ipc_bytes);
    assert_eq!(batches.len(), 2);
    assert_eq!(
        batches[0]
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        101
    );
    assert!(batches[1].column(1).is_null(0));

    // Cancel triggers StopQueryExecution
    let cancel_ctx = test_ctx(true);
    let cancel_tok = cancel_ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(45)).await;
        cancel_tok.cancel();
    });
    let cancel_res = driver
        .execute_query(&cancel_ctx, "SELECT * FROM clicks -- CANCEL_ATHENA")
        .await;
    assert!(matches!(cancel_res, Err(CairnError::Cancelled)));
    assert!(seen_stops
        .lock()
        .unwrap()
        .iter()
        .any(|s| s == "exec-cancel-1"));

    // ListTableMetadata introspection includes regular columns + partition keys
    let schema = driver.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "analytics");
    assert_eq!(schema.namespaces[0].tables[0].name, "clicks");
    assert_eq!(schema.namespaces[0].tables[0].columns.len(), 3);
    assert_eq!(schema.namespaces[0].tables[0].columns[2].name, "dt");

    driver.disconnect().await.unwrap();
    server.abort();
}

// ===========================================================================
// 4. Oracle ORDS REST-Enabled SQL Tests
// ===========================================================================

#[tokio::test]
async fn oracle_ords_e2e_resultset_introspect_explain_readonly_and_airgap() {
    let dir = tempdir().unwrap();

    // Air-Gap blocks non-loopback Oracle ORDS endpoint
    let airgap_err = OracleDriver::connect(OracleConnectOptions {
        base_url: "https://adb.us-ashburn-1.oraclecloudapps.com".to_string(),
        schema: "hr".to_string(),
        auth: OracleAuth::BearerToken(SecretString::new("oci-tok")),
        read_only: false,
        air_gapped: true,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
    })
    .await
    .err()
    .unwrap();
    assert!(matches!(airgap_err, CairnError::PolicyDenied(_)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((method, path, headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                assert_eq!(method, "POST");
                assert_eq!(path, "/ords/hr/_/sql");
                assert!(headers.contains("Content-Type: application/sql"));
                assert!(headers.contains("Authorization: Basic "));

                let sql = body.trim();
                if sql.contains("FROM DUAL") {
                    let resp = serde_json::json!({
                        "items": [{
                            "statementId": 1,
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [{"columnName": "OK", "jsonColumnName": "ok", "columnTypeName": "NUMBER", "precision": 1, "scale": 0}],
                                "items": [{"ok": 1}]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("V$VERSION") {
                    let resp = serde_json::json!({
                        "items": [{
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [{"columnName": "BANNER", "jsonColumnName": "banner", "columnTypeName": "VARCHAR2"}],
                                "items": [{"banner": "Oracle Database 23ai Enterprise Edition"}]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("FROM USER_TABLES") {
                    let resp = serde_json::json!({
                        "items": [{
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [{"columnName": "TABLE_NAME", "jsonColumnName": "table_name", "columnTypeName": "VARCHAR2"}],
                                "items": [{"table_name": "EMPLOYEES"}]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("FROM ALL_TAB_COLUMNS") {
                    let resp = serde_json::json!({
                        "items": [{
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [],
                                "items": [
                                    {"owner": "HR", "table_name": "EMPLOYEES", "column_name": "EMP_ID", "data_type": "NUMBER", "nullable": "N", "data_default": null},
                                    {"owner": "HR", "table_name": "EMPLOYEES", "column_name": "DEPT_ID", "data_type": "NUMBER", "nullable": "Y", "data_default": null}
                                ]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("FROM ALL_CONSTRAINTS") {
                    let resp = serde_json::json!({
                        "items": [{
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [],
                                "items": [
                                    {"table_name": "EMPLOYEES", "constraint_name": "PK_EMP", "constraint_type": "P", "column_name": "EMP_ID", "ref_table": null, "ref_column": null},
                                    {"table_name": "EMPLOYEES", "constraint_name": "FK_DEPT", "constraint_type": "R", "column_name": "DEPT_ID", "ref_table": "DEPARTMENTS", "ref_column": "ID"}
                                ]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("EXPLAIN PLAN FOR") {
                    let resp = serde_json::json!({
                        "items": [
                            {"statementId": 1, "errorCode": 0, "response": ["Explained."]},
                            {
                                "statementId": 2,
                                "errorCode": 0,
                                "resultSet": {
                                    "metadata": [{"columnName": "PLAN_TABLE_OUTPUT", "jsonColumnName": "plan_table_output", "columnTypeName": "VARCHAR2"}],
                                    "items": [
                                        {"plan_table_output": "| Id | Operation         | Name      |"},
                                        {"plan_table_output": "|  0 | SELECT STATEMENT  |           |"},
                                        {"plan_table_output": "|  1 | TABLE ACCESS FULL | EMPLOYEES |"}
                                    ]
                                }
                            }
                        ]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if sql.contains("MISSING_TBL") {
                    let resp = serde_json::json!({
                        "items": [{
                            "statementId": 1,
                            "errorCode": 942,
                            "errorDetails": "ORA-00942: table or view does not exist"
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else {
                    let resp = serde_json::json!({
                        "items": [{
                            "statementId": 1,
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [
                                    {"columnName": "EMP_ID", "jsonColumnName": "emp_id", "columnTypeName": "NUMBER", "precision": 10, "scale": 0, "isNullable": 0},
                                    {"columnName": "SALARY", "jsonColumnName": "salary", "columnTypeName": "NUMBER", "precision": 10, "scale": 2, "isNullable": 1},
                                    {"columnName": "FULL_NAME", "jsonColumnName": "full_name", "columnTypeName": "VARCHAR2", "isNullable": 1}
                                ],
                                "items": [
                                    {"emp_id": 7, "salary": 95000.5, "full_name": "Ada"},
                                    {"emp_id": 8, "salary": null, "full_name": "Grace"}
                                ]
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                }
            });
        }
    });

    let driver = OracleDriver::connect(OracleConnectOptions {
        base_url: format!("http://127.0.0.1:{port}"),
        schema: "hr".to_string(),
        auth: OracleAuth::Basic {
            username: "hr".to_string(),
            password: SecretString::new("oracle-secret"),
        },
        read_only: true,
        air_gapped: false,
        tls: TlsConfig::default(),
        spill_dir: Some(dir.path().to_path_buf()),
        connect_timeout: None,
        io_timeout: None,
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Oracle);
    assert_eq!(driver.dialect(), SqlDialect::Oracle);

    let ctx = test_ctx(true);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.server_version.unwrap().contains("23ai"));

    // Read-Only guard blocks DELETE
    let ro_err = driver
        .execute_query(&ctx, "DELETE FROM EMPLOYEES WHERE EMP_ID = 7")
        .await
        .err()
        .unwrap();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // SELECT parses metadata + items into typed Arrow RecordBatch
    let outcome = driver
        .execute_query(&ctx, "SELECT EMP_ID, SALARY, FULL_NAME FROM EMPLOYEES")
        .await
        .unwrap();
    let RelationalExecutionOutcome::ResultSet { handle, .. } = outcome else {
        panic!("expected ResultSet");
    };
    assert_eq!(handle.total_rows, 2);
    let ipc_bytes = handle.read_slice_ipc(0, 10).unwrap();
    let batches = read_ipc_batches(&ipc_bytes);
    let b = &batches[0];
    assert_eq!(
        b.column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        7
    );
    assert!(
        (b.column(1)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(0)
            - 95000.5)
            .abs()
            < 1e-9
    );
    assert!(b.column(1).is_null(1));
    assert_eq!(
        b.column(2)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(1),
        "Grace"
    );

    // ORA-00942 surfaced inside HTTP 200 items[]
    let ora_err = driver
        .execute_query(&ctx, "SELECT * FROM MISSING_TBL")
        .await
        .err()
        .unwrap();
    assert!(ora_err.to_string().contains("ORA-00942"));

    // Introspection includes PK & FK from ALL_CONSTRAINTS
    let schema = driver.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].name, "HR");
    let tbl = &schema.namespaces[0].tables[0];
    assert_eq!(tbl.name, "EMPLOYEES");
    assert!(tbl.columns[0].is_primary_key);
    assert_eq!(tbl.foreign_keys.len(), 1);
    assert_eq!(tbl.foreign_keys[0].referenced_table, "DEPARTMENTS");

    // EXPLAIN PLAN
    let explain = driver
        .explain_structured(&ctx, "SELECT * FROM EMPLOYEES", false)
        .await
        .unwrap();
    assert_eq!(explain.engine, EngineId::Oracle);
    assert!(explain.raw_plan.contains("TABLE ACCESS FULL"));

    driver.disconnect().await.unwrap();
    server.abort();
}

// ===========================================================================
// 5. Cloud IAM Native Auth Tests (AwsRdsIam, GcpCloudSqlIam/Adc, AzureEntra)
// ===========================================================================

fn base_connection_config(
    engine: EngineId,
    host: &str,
    port: u16,
    tls_enabled: bool,
    cloud_auth: CloudAuthConfig,
) -> ConnectionConfig {
    ConnectionConfig {
        profile_id: Uuid::new_v4(),
        name: "cloud-test".to_string(),
        engine,
        environment: EnvironmentTag::Development,
        read_only: false,
        host: Some(host.to_string()),
        port: Some(port),
        database: Some("appdb".to_string()),
        username: Some("iam_user".to_string()),
        file_path: None,
        tls_enabled,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: Some(cloud_auth),
    }
}

#[tokio::test]
async fn cloud_iam_aws_rds_iam_requires_tls_and_injects_presigned_password() {
    assert_eq!(
        infer_aws_region_from_rds_host("prod-db.c123456.ap-northeast-1.rds.amazonaws.com")
            .as_deref(),
        Some("ap-northeast-1")
    );

    let cfg = base_connection_config(
        EngineId::Postgres,
        "mydb.c12345.us-east-1.rds.amazonaws.com",
        5432,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: CloudAuthMode::AwsRdsIam,
            ..Default::default()
        },
    );

    let creds = MemoryCredentialProvider::new();
    creds
        .store_secret(
            cfg.profile_id,
            CredentialKind::AwsAccessKeyId,
            SecretString::new("AKIAIOSFODNN7EXAMPLE"),
        )
        .await
        .unwrap();
    creds
        .store_secret(
            cfg.profile_id,
            CredentialKind::AwsSecretAccessKey,
            SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        )
        .await
        .unwrap();

    let cache = Arc::new(CloudTokenCache::new());
    let runtime = CloudIamRuntimeOptions {
        token_cache: Some(Arc::clone(&cache)),
        ..Default::default()
    };
    let cancel = CancellationToken::new();

    // Fail-closed when TLS is disabled!
    let mut pg_no_tls = PostgresConnectOptions {
        engine: EngineId::Postgres,
        host: "mydb.c12345.us-east-1.rds.amazonaws.com".to_string(),
        port: 5432,
        database: "appdb".to_string(),
        username: "iam_user".to_string(),
        password: None,
        read_only: false,
        tls: TlsConfig {
            enabled: false,
            ..TlsConfig::default()
        },
        spill_dir: None,
        connect_timeout: None,
    };
    let tls_err = pg_no_tls
        .apply_cloud_iam(&cfg, &creds, &runtime, &cancel)
        .await
        .err()
        .unwrap();
    assert!(matches!(tls_err, CairnError::Tls(_)));

    // Succeeds when TLS is enabled and injects presigned RDS token into password
    let mut pg_tls = PostgresConnectOptions {
        tls: TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        ..pg_no_tls
    };
    let applied = pg_tls
        .apply_cloud_iam(&cfg, &creds, &runtime, &cancel)
        .await
        .unwrap();
    assert!(applied);
    let pw = pg_tls.password.as_ref().unwrap().expose();
    assert!(pw.starts_with("mydb.c12345.us-east-1.rds.amazonaws.com:5432/?"));
    assert!(pw.contains("Action=connect"));
    assert!(pw.contains("DBUser=iam_user"));
    assert!(pw.contains("rds-db"));
    assert!(pw.contains("X-Amz-Signature="));
    assert_eq!(cache.len(), 1);

    // MySQL with RDS IAM also injects token
    let mysql_cfg = base_connection_config(
        EngineId::Mysql,
        "mydb.c12345.us-east-1.rds.amazonaws.com",
        3306,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: CloudAuthMode::AwsRdsIam,
            aws_region: Some("us-east-1".to_string()),
            ..Default::default()
        },
    );
    creds
        .store_secret(
            mysql_cfg.profile_id,
            CredentialKind::AwsAccessKeyId,
            SecretString::new("AKIAIOSFODNN7EXAMPLE"),
        )
        .await
        .unwrap();
    creds
        .store_secret(
            mysql_cfg.profile_id,
            CredentialKind::AwsSecretAccessKey,
            SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        )
        .await
        .unwrap();

    let mut my_opts = MysqlConnectOptions {
        engine: EngineId::Mysql,
        host: "mydb.c12345.us-east-1.rds.amazonaws.com".to_string(),
        port: 3306,
        database: Some("appdb".to_string()),
        username: "iam_user".to_string(),
        password: None,
        read_only: false,
        tls: TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        spill_dir: None,
        connect_timeout: None,
    };
    assert!(my_opts
        .apply_cloud_iam(&mysql_cfg, &creds, &runtime, &cancel)
        .await
        .unwrap());
    assert!(my_opts
        .password
        .as_ref()
        .unwrap()
        .expose()
        .contains(":3306/?"));
}

#[tokio::test]
async fn cloud_iam_gcp_cloud_sql_and_azure_entra_inject_tokens_for_pg_bq_and_mssql() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured_bodies = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let cap_bg = Arc::clone(&captured_bodies);

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let cap = Arc::clone(&cap_bg);
            tokio::spawn(async move {
                let Some((_method, path, _headers, body)) = read_mock_http_request(&mut sock).await
                else {
                    return;
                };
                cap.lock().unwrap().push((path.clone(), body.clone()));
                if path == "/gcp-token" {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"{"access_token":"ya29.mock-gcp-token","expires_in":3600,"token_type":"Bearer"}"#,
                    )
                    .await;
                } else if path.contains("/oauth2/v2.0/token") {
                    let tok = if body.contains("ossrdbms-aad.database.windows.net") {
                        "eyJ.mock-azure-ossrdbms-token"
                    } else {
                        "eyJ.mock-azure-sql-token"
                    };
                    let resp = serde_json::json!({
                        "access_token": tok,
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                }
            });
        }
    });

    let creds = MemoryCredentialProvider::new();
    let cancel = CancellationToken::new();
    let runtime = CloudIamRuntimeOptions {
        gcp_token_uri: Some(format!("http://127.0.0.1:{port}/gcp-token")),
        azure_authority_url: Some(format!("http://127.0.0.1:{port}")),
        ..Default::default()
    };

    // 1. GCP Cloud SQL IAM (Service Account JSON) -> PostgreSQL password
    let gcp_sa_json = serde_json::json!({
        "type": "service_account",
        "project_id": "demo-proj",
        "client_email": "sql-iam@demo-proj.iam.gserviceaccount.com",
        "private_key": test_rsa_pem().expose(),
        "private_key_id": "key-1",
        "token_uri": format!("http://127.0.0.1:{port}/gcp-token")
    })
    .to_string();

    let pg_gcp_cfg = base_connection_config(
        EngineId::Postgres,
        "10.0.0.5",
        5432,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpCloudSqlIam,
            gcp_project_id: Some("demo-proj".to_string()),
            ..Default::default()
        },
    );
    creds
        .store_secret(
            pg_gcp_cfg.profile_id,
            CredentialKind::GcpServiceAccountJson,
            SecretString::new(&gcp_sa_json),
        )
        .await
        .unwrap();

    let mut pg_opts = PostgresConnectOptions {
        engine: EngineId::Postgres,
        host: "10.0.0.5".to_string(),
        port: 5432,
        database: "appdb".to_string(),
        username: "sql-iam@demo-proj.iam".to_string(),
        password: None,
        read_only: false,
        tls: TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        spill_dir: None,
        connect_timeout: None,
    };
    assert!(pg_opts
        .apply_cloud_iam(&pg_gcp_cfg, &creds, &runtime, &cancel)
        .await
        .unwrap());
    assert_eq!(
        pg_opts.password.as_ref().unwrap().expose(),
        "ya29.mock-gcp-token"
    );

    // 2. GCP ADC -> BigQuery Bearer access_token
    let bq_cfg = base_connection_config(
        EngineId::BigQuery,
        "bigquery.googleapis.com",
        443,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpAdc,
            gcp_project_id: Some("demo-proj".to_string()),
            ..Default::default()
        },
    );
    creds
        .store_secret(
            bq_cfg.profile_id,
            CredentialKind::GcpServiceAccountJson,
            SecretString::new(&gcp_sa_json),
        )
        .await
        .unwrap();
    let mut bq_opts = BigQueryConnectOptions {
        project_id: "demo-proj".to_string(),
        dataset: None,
        location: None,
        access_token: None,
        endpoint_url: None,
        maximum_bytes_billed: None,
        read_only: true,
        tls: TlsConfig::default(),
        spill_dir: None,
        connect_timeout: None,
        io_timeout: None,
    };
    assert!(bq_opts
        .apply_cloud_iam(&bq_cfg, &creds, &runtime, &cancel)
        .await
        .unwrap());
    assert_eq!(
        bq_opts.access_token.as_ref().unwrap().expose(),
        "ya29.mock-gcp-token"
    );

    // 3. Azure Entra Client Secret -> PostgreSQL password (OssRdbms scope)
    let pg_az_cfg = base_connection_config(
        EngineId::Postgres,
        "myserver.postgres.database.azure.com",
        5432,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Azure),
            auth_mode: CloudAuthMode::AzureEntraClientSecret,
            azure_tenant_id: Some("tenant-123".to_string()),
            azure_client_id: Some("client-456".to_string()),
            ..Default::default()
        },
    );
    creds
        .store_secret(
            pg_az_cfg.profile_id,
            CredentialKind::AzureClientSecret,
            SecretString::new("az-client-secret"),
        )
        .await
        .unwrap();
    let mut pg_az_opts = PostgresConnectOptions {
        engine: EngineId::Postgres,
        host: "myserver.postgres.database.azure.com".to_string(),
        port: 5432,
        database: "appdb".to_string(),
        username: "app-sp".to_string(),
        password: None,
        read_only: false,
        tls: TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        spill_dir: None,
        connect_timeout: None,
    };
    assert!(pg_az_opts
        .apply_cloud_iam(&pg_az_cfg, &creds, &runtime, &cancel)
        .await
        .unwrap());
    assert_eq!(
        pg_az_opts.password.as_ref().unwrap().expose(),
        "eyJ.mock-azure-ossrdbms-token"
    );

    // 4. Azure Entra Device Code refresh -> MSSQL FEDAUTH access_token (AzureSql scope)
    let mssql_az_cfg = base_connection_config(
        EngineId::SqlServer,
        "myserver.database.windows.net",
        1433,
        true,
        CloudAuthConfig {
            provider: Some(CloudProvider::Azure),
            auth_mode: CloudAuthMode::AzureEntraDeviceCode,
            azure_tenant_id: Some("tenant-123".to_string()),
            azure_client_id: Some("client-456".to_string()),
            ..Default::default()
        },
    );
    creds
        .store_secret(
            mssql_az_cfg.profile_id,
            CredentialKind::AzureRefreshToken,
            SecretString::new("az-refresh-tok"),
        )
        .await
        .unwrap();
    let mut mssql_opts = MssqlConnectOptions {
        host: "myserver.database.windows.net".to_string(),
        port: 1433,
        database: "appdb".to_string(),
        username: String::new(),
        password: None,
        access_token: None,
        read_only: false,
        tls: TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        tls_strict_tds8: false,
        spill_dir: None,
        connect_timeout: None,
    };
    assert!(mssql_opts
        .apply_cloud_iam(&mssql_az_cfg, &creds, &runtime, &cancel)
        .await
        .unwrap());
    assert_eq!(
        mssql_opts.access_token.as_ref().unwrap().expose(),
        "eyJ.mock-azure-sql-token"
    );

    // Verify both Entra scopes were requested cleanly
    let bodies = captured_bodies.lock().unwrap();
    assert!(bodies
        .iter()
        .any(|(p, b)| p.contains("tenant-123") && b.contains("ossrdbms-aad.database.windows.net")));
    assert!(bodies
        .iter()
        .any(|(p, b)| p.contains("tenant-123") && b.contains("database.windows.net")));

    server.abort();
}

#[tokio::test]
async fn cloud_iam_windows_az_cmd_cache_key_completeness_and_entra_rolling_refresh() {
    use cairn_core::{CloudAuthConfig, CloudAuthMode, CredentialKind, CredentialProvider};
    use cairn_drivers_sql::{
        azure_cli_candidates_for_os, cache_key_for_config, resolve_sql_cloud_iam_secret,
    };

    // 1. Windows resolves `az.cmd` before `az`; non-Windows uses `az`; explicit custom path preserved
    assert_eq!(
        azure_cli_candidates_for_os(None, true),
        vec!["az.cmd".to_string(), "az".to_string()]
    );
    assert_eq!(
        azure_cli_candidates_for_os(Some("az"), true),
        vec!["az.cmd".to_string(), "az".to_string()]
    );
    assert_eq!(
        azure_cli_candidates_for_os(Some(r"C:\Azure\az.cmd"), true),
        vec![r"C:\Azure\az.cmd".to_string()]
    );
    assert_eq!(
        azure_cli_candidates_for_os(None, false),
        vec!["az".to_string()]
    );

    // 2. cache_key_for_config differentiates role/profile/tenant/client/project identity
    let pid = Uuid::new_v4();
    let base_cfg = ConnectionConfig {
        profile_id: pid,
        name: "iam-test".to_string(),
        engine: EngineId::Postgres,
        environment: EnvironmentTag::Development,
        read_only: false,
        host: Some("db.example.com".to_string()),
        port: Some(5432),
        database: Some("app".to_string()),
        username: Some("iam_user".to_string()),
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    };
    let auth_a = CloudAuthConfig {
        auth_mode: CloudAuthMode::AwsRdsIam,
        aws_profile: Some("dev".to_string()),
        aws_role_arn: Some("arn:aws:iam::111111111111:role/RoleA".to_string()),
        azure_tenant_id: Some("tenant-a".to_string()),
        azure_client_id: Some("client-a".to_string()),
        gcp_project_id: Some("proj-a".to_string()),
        ..CloudAuthConfig::default()
    };
    let mut auth_b = auth_a.clone();
    auth_b.aws_role_arn = Some("arn:aws:iam::111111111111:role/RoleB".to_string());
    assert_ne!(
        cache_key_for_config(&base_cfg, &auth_a),
        cache_key_for_config(&base_cfg, &auth_b)
    );
    let mut auth_c = auth_a.clone();
    auth_c.azure_tenant_id = Some("tenant-b".to_string());
    assert_ne!(
        cache_key_for_config(&base_cfg, &auth_a),
        cache_key_for_config(&base_cfg, &auth_c)
    );
    let mut auth_d = auth_a.clone();
    auth_d.gcp_project_id = Some("proj-b".to_string());
    assert_ne!(
        cache_key_for_config(&base_cfg, &auth_a),
        cache_key_for_config(&base_cfg, &auth_d)
    );

    // 3. Entra ID rolling refresh_token is persisted back to CredentialProvider
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let _ = read_mock_http_request(&mut sock).await;
            let resp = serde_json::json!({
                "access_token": "eyJ.fresh-access-1",
                "refresh_token": "rt-rotated-v2",
                "expires_in": 3600,
                "token_type": "Bearer"
            })
            .to_string();
            write_http_response(&mut sock, 200, "application/json", &resp).await;
        }
    });

    let creds = MemoryCredentialProvider::new();
    creds
        .store_secret(
            pid,
            CredentialKind::AzureRefreshToken,
            SecretString::new("rt-initial-v1"),
        )
        .await
        .unwrap();

    let mut cfg = base_cfg.clone();
    cfg.cloud_auth = Some(CloudAuthConfig {
        auth_mode: CloudAuthMode::AzureEntraDeviceCode,
        azure_tenant_id: Some("tenant-roll".to_string()),
        azure_client_id: Some("client-roll".to_string()),
        ..CloudAuthConfig::default()
    });
    let runtime = CloudIamRuntimeOptions {
        azure_authority_url: Some(format!("http://{addr}")),
        ..CloudIamRuntimeOptions::default()
    };
    let cancel = CancellationToken::new();
    let resolved = resolve_sql_cloud_iam_secret(&cfg, &creds, &runtime, &cancel)
        .await
        .unwrap()
        .expect("resolved entra token");
    assert_eq!(resolved.secret.expose(), "eyJ.fresh-access-1");

    let stored_rt = creds
        .resolve_secret(pid, CredentialKind::AzureRefreshToken)
        .await
        .unwrap()
        .expect("rotated refresh token persisted");
    assert_eq!(stored_rt.expose(), "rt-rotated-v2");

    server.abort();
}

#[test]
fn duckdb_multi_statement_json_and_mysql_tx_transitions() {
    use cairn_drivers_sql::detect_mysql_tx_transition;

    // DuckDB multi-statement script emitting multiple multi-line JSON arrays returns final non-empty set
    let multi_stmt_output = r#"[{"Count": 1}]
[
  {"id": 10, "name": "alpha"},
  {"id": 20, "name": "beta"}
]"#;
    let rows = parse_duckdb_json_rows(multi_stmt_output).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], 10);
    assert_eq!(rows[1]["name"], "beta");

    // MySQL transaction state transitions
    assert_eq!(detect_mysql_tx_transition("BEGIN;"), Some(true));
    assert_eq!(detect_mysql_tx_transition("START TRANSACTION;"), Some(true));
    assert_eq!(detect_mysql_tx_transition("START REPLICA;"), None);
    assert_eq!(detect_mysql_tx_transition("SELECT 1;"), None);
    assert_eq!(
        detect_mysql_tx_transition("ROLLBACK TO SAVEPOINT sp1;"),
        None
    );
    assert_eq!(detect_mysql_tx_transition("COMMIT;"), Some(false));
    assert_eq!(detect_mysql_tx_transition("ROLLBACK;"), Some(false));
    assert_eq!(
        detect_mysql_tx_transition("BEGIN; INSERT INTO t VALUES (1); COMMIT;"),
        Some(false)
    );
    assert_eq!(
        detect_mysql_tx_transition("BEGIN; INSERT INTO t VALUES (1);"),
        Some(true)
    );
    assert_eq!(
        detect_mysql_tx_transition("BEGIN; CREATE TABLE t (id INT);"),
        Some(false)
    );
}
