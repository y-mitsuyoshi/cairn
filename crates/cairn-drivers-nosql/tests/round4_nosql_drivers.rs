#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cairn_core::http_client::{sha256_hex, HttpClientConfig, HttpScheme};
use cairn_core::tls::TlsConfig;
use cairn_core::{
    CairnError, DataSourceDriver, DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext,
    KvTopology, KvValueType, SecretString,
};
use cairn_drivers_nosql::{
    build_couchdb_mango_body, build_dynamodb_find_request, build_es_search_body,
    decode_attribute_value, decode_dynamodb_item, encode_attribute_value,
    encode_couchdb_doc_id_path, encode_dynamodb_item, encode_memcached_exptime, error_body_preview,
    find_es_task_ids_by_opaque_id, glob_matches, is_typed_attribute_value,
    is_valid_dynamodb_number_str, truncate_utf8_preview, upgrade_to_https_if_requested,
    url_has_explicit_port, validate_couchdb_db_name, validate_couchdb_doc_id, validate_es_doc_id,
    validate_es_index, validate_es_task_id, validate_memcached_key, CouchDbAuth,
    CouchDbConnectOptions, CouchDbDriver, DynamoDbConnectOptions, DynamoDbDriver, DynamoKeyAttr,
    ElasticsearchAuth, ElasticsearchConnectOptions, ElasticsearchDriver, MemcachedConnectOptions,
    MemcachedDriver, MAX_ERROR_BODY_PREVIEW_BYTES,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    method: String,
    path_and_query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct MockHttpResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockHttpResponse {
    fn json(status: u16, value: Value) -> Self {
        let body = serde_json::to_vec(&value).unwrap();
        Self {
            status,
            reason: status_reason(status),
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body,
        }
    }

    fn empty(status: u16, headers: Vec<(String, String)>) -> Self {
        Self {
            status,
            reason: status_reason(status),
            headers,
            body: Vec::new(),
        }
    }
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Error",
    }
}

type MockHttpHandler = Arc<
    dyn Fn(RecordedHttpRequest) -> Pin<Box<dyn Future<Output = MockHttpResponse> + Send>>
        + Send
        + Sync,
>;

async fn spawn_mock_http_server(
    handler: MockHttpHandler,
) -> (u16, Arc<Mutex<Vec<RecordedHttpRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::<RecordedHttpRequest>::new()));
    let recorded_srv = Arc::clone(&recorded);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let h = Arc::clone(&handler);
            let log = Arc::clone(&recorded_srv);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);

                let mut req_line = String::new();
                if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                    return;
                }
                let parts: Vec<&str> = req_line.split_whitespace().collect();
                if parts.len() < 2 {
                    return;
                }
                let method = parts[0].to_string();
                let path_and_query = parts[1].to_string();

                let mut headers = HashMap::new();
                loop {
                    let mut hline = String::new();
                    if reader.read_line(&mut hline).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let trimmed = hline.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }

                let content_len = headers
                    .get("content-length")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 && reader.read_exact(&mut body).await.is_err() {
                    return;
                }

                let req = RecordedHttpRequest {
                    method: method.clone(),
                    path_and_query,
                    headers,
                    body,
                };
                if let Ok(mut guard) = log.lock() {
                    guard.push(req.clone());
                }

                let resp = h(req).await;
                let mut wire = format!("HTTP/1.1 {} {}\r\n", resp.status, resp.reason);
                for (k, v) in &resp.headers {
                    wire.push_str(&format!("{k}: {v}\r\n"));
                }
                wire.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                wire.push_str("Connection: close\r\n\r\n");

                let _ = write_half.write_all(wire.as_bytes()).await;
                if method != "HEAD" && !resp.body.is_empty() {
                    let _ = write_half.write_all(&resp.body).await;
                }
                let _ = write_half.flush().await;
            });
        }
    });

    (port, recorded)
}

#[tokio::test]
async fn elasticsearch_driver_e2e_search_aggs_crud_bulk_cancel_metrics_and_ro() {
    let dir = tempdir().unwrap();
    let last_opaque = Arc::new(Mutex::new(String::new()));
    let cancelled_tasks = Arc::new(Mutex::new(Vec::<String>::new()));

    let last_opaque_srv = Arc::clone(&last_opaque);
    let cancelled_srv = Arc::clone(&cancelled_tasks);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let last_opaque = Arc::clone(&last_opaque_srv);
        let cancelled = Arc::clone(&cancelled_srv);
        Box::pin(async move {
            // Verify ApiKey authorization header on every request
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("ApiKey SuperSecretApiKeyToken")
            );

            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => MockHttpResponse::json(
                    200,
                    json!({
                        "name": "node-1",
                        "cluster_name": "cairn-os-cluster",
                        "version": {
                            "distribution": "opensearch",
                            "number": "2.15.0"
                        }
                    }),
                ),
                ("GET", p) if p.starts_with("/_cat/indices") => MockHttpResponse::json(
                    200,
                    json!([
                        { "index": ".opendistro_security", "docs.count": "10", "status": "open" },
                        { "index": "orders", "docs.count": "420", "status": "open" },
                        { "index": "events", "docs.count": "15", "status": "open" }
                    ]),
                ),
                ("POST", "/orders/_search") => {
                    let parsed: Value = serde_json::from_slice(&req.body).unwrap();
                    if parsed.get("aggs").is_some() {
                        return MockHttpResponse::json(
                            200,
                            json!({
                                "hits": { "hits": [] },
                                "aggregations": {
                                    "by_status": {
                                        "buckets": [
                                            { "key": "paid", "doc_count": 300 },
                                            { "key": "pending", "doc_count": 120 }
                                        ]
                                    }
                                }
                            }),
                        );
                    }
                    // Slow search simulation for cancellation test
                    if parsed.to_string().contains("slow_cancel_probe") {
                        if let Some(op) = req.headers.get("x-opaque-id") {
                            *last_opaque.lock().unwrap() = op.clone();
                        }
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    MockHttpResponse::json(
                        200,
                        json!({
                            "hits": {
                                "total": { "value": 2 },
                                "hits": [
                                    {
                                        "_index": "orders",
                                        "_id": "ord-1",
                                        "_score": 1.5,
                                        "_source": { "status": "paid", "amount": 99 }
                                    },
                                    {
                                        "_index": "orders",
                                        "_id": "ord-2",
                                        "_score": 1.2,
                                        "_source": { "status": "paid", "amount": 42 }
                                    }
                                ]
                            }
                        }),
                    )
                }
                ("PUT", p) if p.starts_with("/orders/_doc/") => MockHttpResponse::json(
                    200,
                    json!({ "_id": "doc/with space#1", "result": "created" }),
                ),
                ("POST", p) if p.starts_with("/orders/_doc") => {
                    MockHttpResponse::json(201, json!({ "_id": "auto-99", "result": "created" }))
                }
                ("DELETE", p) if p.starts_with("/orders/_doc/") => {
                    MockHttpResponse::json(200, json!({ "result": "deleted" }))
                }
                ("POST", p) if p.starts_with("/_bulk") => {
                    let ct = req.headers.get("content-type").map(String::as_str);
                    assert_eq!(ct, Some("application/x-ndjson"));
                    MockHttpResponse::json(200, json!({ "errors": false, "items": [] }))
                }
                ("GET", p) if p.starts_with("/_tasks") => {
                    let op = last_opaque.lock().unwrap().clone();
                    MockHttpResponse::json(
                        200,
                        json!({
                            "nodes": {
                                "n1": {
                                    "name": "node-1",
                                    "tasks": {
                                        "n1:777": {
                                            "action": "indices:data/read/search",
                                            "running_time_in_nanos": 500_000_000u64,
                                            "cancellable": true,
                                            "description": "indices[orders]",
                                            "headers": { "X-Opaque-Id": op }
                                        }
                                    }
                                }
                            }
                        }),
                    )
                }
                ("POST", p) if p.starts_with("/_tasks/") && p.ends_with("/_cancel") => {
                    cancelled.lock().unwrap().push(p.to_string());
                    MockHttpResponse::json(200, json!({ "nodes": {} }))
                }
                ("GET", "/_cluster/health") => MockHttpResponse::json(
                    200,
                    json!({
                        "status": "green",
                        "number_of_nodes": 3,
                        "active_shards": 12,
                        "active_primary_shards": 6,
                        "unassigned_shards": 0
                    }),
                ),
                ("GET", "/_nodes/stats/jvm,indices") => MockHttpResponse::json(
                    200,
                    json!({
                        "nodes": {
                            "n1": {
                                "indices": {
                                    "docs": { "count": 435 },
                                    "store": { "size_in_bytes": 1048576 },
                                    "search": { "query_total": 88 }
                                },
                                "jvm": {
                                    "mem": {
                                        "heap_used_in_bytes": 500_000_000u64,
                                        "heap_max_in_bytes": 1_000_000_000u64
                                    }
                                }
                            }
                        }
                    }),
                ),
                _ => MockHttpResponse::json(404, json!({ "error": "not_found" })),
            }
        })
    });

    let (port, recorded) = spawn_mock_http_server(handler).await;

    // 1. Redacted Debug & plaintext non-loopback credential refusal
    let remote_plaintext = ElasticsearchConnectOptions {
        endpoint_url: "http://es.prod.internal:9200".to_string(),
        auth: ElasticsearchAuth::ApiKey(SecretString::new("SuperSecretApiKeyToken")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(1_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };
    let dbg = format!("{remote_plaintext:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("SuperSecretApiKeyToken"));
    assert!(matches!(
        ElasticsearchDriver::connect(remote_plaintext).await,
        Err(CairnError::Tls(_))
    ));

    // 2. Real RW E2E against mock server
    let driver = ElasticsearchDriver::connect(ElasticsearchConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        auth: ElasticsearchAuth::ApiKey(SecretString::new("SuperSecretApiKeyToken")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Elasticsearch);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let ping = driver.ping(&ctx).await.unwrap();
    assert!(ping.ok);
    assert_eq!(ping.server_version.as_deref(), Some("OpenSearch 2.15.0"));

    let doc = driver.document().unwrap();
    let cols = doc.list_collections(&ctx).await.unwrap();
    assert_eq!(cols.len(), 3);
    assert_eq!(cols[0].name, "events");
    assert_eq!(cols[1].name, "orders");
    assert_eq!(cols[1].estimated_document_count, Some(420));
    assert_eq!(cols[2].name, ".opendistro_security");

    // Search -> 0600 NDJSON spill
    let outcome = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "cairn-os-cluster".to_string(),
                collection: "orders".to_string(),
                filter_json: r#"{"status":"paid"}"#.to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(50),
                max_time_ms: Some(5_000),
            },
        )
        .await
        .unwrap();
    let spill_path = outcome.handle.data_path.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&spill_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let rows = outcome.handle.read_slice(0, 10).unwrap();
    assert_eq!(rows.len(), 2);
    let r0: Value = serde_json::from_str(&rows[0]).unwrap();
    assert_eq!(r0["_id"], "ord-1");
    assert_eq!(r0["amount"], 99);
    drop(outcome);
    assert!(!spill_path.exists());

    // Aggregation -> NDJSON buckets
    let agg_out = doc
        .execute_aggregate(
            &ctx,
            "cairn-os-cluster",
            "orders",
            r#"{"by_status":{"terms":{"field":"status"}}}"#,
            Some(5_000),
        )
        .await
        .unwrap();
    let agg_rows = agg_out.handle.read_slice(0, 10).unwrap();
    assert_eq!(agg_rows.len(), 2);
    assert!(agg_rows[0].contains("paid"));

    // CRUD + percent-encoded doc ID + _bulk
    let created_id = doc
        .insert_document(
            &ctx,
            "cairn-os-cluster",
            "orders",
            r#"{"_id":"doc/with space#1","amount":123}"#,
        )
        .await
        .unwrap();
    assert_eq!(created_id, "doc/with space#1");
    assert_eq!(
        doc.replace_document(
            &ctx,
            "cairn-os-cluster",
            "orders",
            r#"{"_id":"doc/with space#1"}"#,
            r#"{"amount":456}"#,
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        doc.delete_document(
            &ctx,
            "cairn-os-cluster",
            "orders",
            r#"{"_id":"doc/with space#1"}"#,
        )
        .await
        .unwrap(),
        1
    );
    let bulk_count = doc
        .insert_documents_batch(
            &ctx,
            "cairn-os-cluster",
            "orders",
            &[
                r#"{"_id":"b1","n":1}"#.to_string(),
                r#"{"n":2}"#.to_string(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(bulk_count, 2);

    // Verify percent-encoding of special doc ID on wire
    {
        let reqs = recorded.lock().unwrap();
        assert!(reqs.iter().any(|r| r
            .path_and_query
            .contains("/orders/_doc/doc%2Fwith%20space%231")));
    }

    // Processes + Metrics
    let procs = doc.list_processes(&ctx).await.unwrap();
    assert_eq!(procs.len(), 1);
    assert_eq!(procs[0].id, "n1:777");
    let metrics = doc.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::Elasticsearch);
    assert!(metrics.summary.contains("OpenSearch 2.15.0"));
    assert!(metrics.metrics.iter().any(|m| m.key == "jvm_heap_used_pct"));

    // Real X-Opaque-Id task cancellation
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let cancel_tok = cancel_ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_tok.cancel();
    });
    let cancelled_res = doc
        .execute_find(
            &cancel_ctx,
            DocumentQuerySpec {
                database: "cairn-os-cluster".to_string(),
                collection: "orders".to_string(),
                filter_json: r#"{"tag":"slow_cancel_probe"}"#.to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(10),
                max_time_ms: None,
            },
        )
        .await;
    assert!(matches!(cancelled_res, Err(CairnError::Cancelled)));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        cancelled_tasks
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("n1%3A777/_cancel")),
        "expected server-side /_tasks/n1%3A777/_cancel call, got {:?}",
        *cancelled_tasks.lock().unwrap()
    );

    // 3. Strict Read-Only blocks all writes & task cancellation
    let ro_driver = ElasticsearchDriver::connect(ElasticsearchConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        auth: ElasticsearchAuth::ApiKey(SecretString::new("SuperSecretApiKeyToken")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: true,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();
    let ro_doc = ro_driver.document().unwrap();
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    assert!(matches!(
        ro_doc
            .insert_document(&ro_ctx, "c", "orders", r#"{"a":1}"#)
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        ro_doc
            .insert_documents_batch(&ro_ctx, "c", "orders", &[r#"{"a":1}"#.to_string()])
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        ro_doc.kill_process(&ro_ctx, "n1:777").await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
}

#[tokio::test]
async fn dynamodb_driver_e2e_sigv4_query_scan_crud_batch_retry_and_ro() {
    let dir = tempdir().unwrap();
    let batch_calls = Arc::new(AtomicUsize::new(0));
    let batch_calls_srv = Arc::clone(&batch_calls);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let batch_calls = Arc::clone(&batch_calls_srv);
        Box::pin(async move {
            // Verify AWS SigV4 signature headers + SHA-256 content hash on EVERY request!
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            assert!(
                auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/"),
                "missing SigV4 Authorization header: {auth}"
            );
            assert!(auth.contains("/dynamodb/aws4_request, SignedHeaders="));
            assert!(auth.contains(", Signature="));
            assert_eq!(
                req.headers.get("x-amz-content-sha256").map(String::as_str),
                Some(sha256_hex(&req.body).as_str())
            );
            assert_eq!(
                req.headers.get("x-amz-security-token").map(String::as_str),
                Some("TempSessionToken999")
            );
            assert_eq!(
                req.headers.get("content-type").map(String::as_str),
                Some("application/x-amz-json-1.0")
            );

            let target = req.headers.get("x-amz-target").cloned().unwrap_or_default();
            let payload: Value = serde_json::from_slice(&req.body).unwrap();

            match target.as_str() {
                "DynamoDB_20120810.ListTables" => {
                    MockHttpResponse::json(200, json!({ "TableNames": ["users"] }))
                }
                "DynamoDB_20120810.DescribeTable" => MockHttpResponse::json(
                    200,
                    json!({
                        "Table": {
                            "TableName": "users",
                            "ItemCount": 12,
                            "TableSizeBytes": 4096,
                            "ProvisionedThroughput": {
                                "ReadCapacityUnits": 5,
                                "WriteCapacityUnits": 5
                            },
                            "KeySchema": [
                                { "AttributeName": "pk", "KeyType": "HASH" },
                                { "AttributeName": "sk", "KeyType": "RANGE" }
                            ]
                        }
                    }),
                ),
                "DynamoDB_20120810.Scan" => {
                    if payload.get("ExclusiveStartKey").is_none() {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "Items": [{
                                    "pk": { "S": "u#1" },
                                    "sk": { "S": "profile" },
                                    "age": { "N": "32" },
                                    "active": { "BOOL": true },
                                    "tags": { "SS": ["admin", "ops"] },
                                    "raw": { "B": "AQID" }
                                }],
                                "LastEvaluatedKey": { "pk": { "S": "u#1" } }
                            }),
                        )
                    } else {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "Items": [{
                                    "pk": { "S": "u#2" },
                                    "sk": { "S": "profile" },
                                    "age": { "N": "28" },
                                    "active": { "BOOL": false }
                                }]
                            }),
                        )
                    }
                }
                "DynamoDB_20120810.Query" => {
                    assert!(payload.get("KeyConditionExpression").is_some());
                    MockHttpResponse::json(
                        200,
                        json!({
                            "Items": [{
                                "pk": { "S": "u#1" },
                                "sk": { "S": "profile" },
                                "role": { "S": "owner" }
                            }]
                        }),
                    )
                }
                "DynamoDB_20120810.PutItem" => MockHttpResponse::json(200, json!({})),
                "DynamoDB_20120810.DeleteItem" => MockHttpResponse::json(
                    200,
                    json!({ "Attributes": { "pk": { "S": "u#1" }, "sk": { "S": "profile" } } }),
                ),
                "DynamoDB_20120810.BatchWriteItem" => {
                    let call_num = batch_calls.fetch_add(1, Ordering::SeqCst);
                    let items = payload["RequestItems"]["users"].as_array().unwrap();
                    assert!(
                        items.len() <= 25,
                        "BatchWriteItem must chunk at <= 25 items"
                    );
                    if call_num == 0 && items.len() == 25 {
                        // Simulate 2 throttled UnprocessedItems on the first chunk to test retry!
                        MockHttpResponse::json(
                            200,
                            json!({
                                "UnprocessedItems": {
                                    "users": [items[23].clone(), items[24].clone()]
                                }
                            }),
                        )
                    } else {
                        MockHttpResponse::json(200, json!({ "UnprocessedItems": {} }))
                    }
                }
                _ => MockHttpResponse::json(400, json!({ "__type": "UnknownOperationException" })),
            }
        })
    });

    let (port, recorded) = spawn_mock_http_server(handler).await;

    // 1. AttributeValue codec round-trip check
    let sample_obj = json!({
        "pk": "u#1",
        "count": 42,
        "flag": true,
        "nothing": null,
        "blob": { "$binary": "AQID" },
        "labels": { "$stringSet": ["a", "b"] },
        "nested": { "list": [1, "x"] }
    });
    let encoded = encode_dynamodb_item(sample_obj.as_object().unwrap()).unwrap();
    assert_eq!(encoded["count"]["N"], "42");
    assert_eq!(encoded["blob"]["B"], "AQID");
    assert_eq!(encoded["labels"]["SS"][0], "a");
    let decoded = Value::Object(decode_dynamodb_item(&encoded));
    assert_eq!(decoded, sample_obj);

    // 2. Redacted Debug & plaintext non-loopback refusal
    let bad_opts = DynamoDbConnectOptions {
        region: "us-east-1".to_string(),
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: Some(SecretString::new("TempSessionToken999")),
        endpoint_url: Some("http://dynamodb.remote.internal:8000".to_string()),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };
    let dbg = format!("{bad_opts:?}");
    assert!(!dbg.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!dbg.contains("wJalrXUtnFEMI"));
    assert!(!dbg.contains("TempSessionToken999"));
    assert!(matches!(
        DynamoDbDriver::connect(bad_opts).await,
        Err(CairnError::Tls(_))
    ));

    // 3. Connect to local mock server
    let driver = DynamoDbDriver::connect(DynamoDbConnectOptions {
        region: "us-east-1".to_string(),
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: Some(SecretString::new("TempSessionToken999")),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::DynamoDb);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    assert!(driver.ping(&ctx).await.unwrap().ok);

    let doc = driver.document().unwrap();
    let cols = doc.list_collections(&ctx).await.unwrap();
    assert_eq!(cols.len(), 1);
    assert_eq!(cols[0].name, "users");
    assert_eq!(cols[0].estimated_document_count, Some(12));

    // Empty filter -> paginated Scan (2 pages via LastEvaluatedKey) -> 0600 NDJSON spill
    let scan_out = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "us-east-1".to_string(),
                collection: "users".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    let scan_rows = scan_out.handle.read_slice(0, 10).unwrap();
    assert_eq!(scan_rows.len(), 2);
    let first: Value = serde_json::from_str(&scan_rows[0]).unwrap();
    assert_eq!(first["pk"], "u#1");
    assert_eq!(first["age"], 32);
    assert_eq!(first["raw"]["$binary"], "AQID");
    assert_eq!(first["tags"]["$stringSet"][0], "admin");

    // Partition-key equality filter -> Smart Query (NOT Scan!)
    let query_out = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "us-east-1".to_string(),
                collection: "users".to_string(),
                filter_json: r#"{"pk":"u#1"}"#.to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(5),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(query_out.handle.total_items, 1);
    assert!(recorded.lock().unwrap().iter().any(|r| r
        .headers
        .get("x-amz-target")
        .map(String::as_str)
        == Some("DynamoDB_20120810.Query")));

    // CRUD + key schema validation on DeleteItem
    let _ = doc
        .insert_document(&ctx, "us-east-1", "users", r#"{"pk":"u#9","sk":"meta"}"#)
        .await
        .unwrap();
    assert!(matches!(
        doc.delete_document(&ctx, "us-east-1", "users", r#"{"pk":"u#1"}"#)
            .await,
        Err(CairnError::InvalidInput(_))
    ));
    assert_eq!(
        doc.delete_document(&ctx, "us-east-1", "users", r#"{"pk":"u#1","sk":"profile"}"#,)
            .await
            .unwrap(),
        1
    );

    // 30-item BatchWriteItem -> 25 + retry(2) + 5 = 3 calls, 30 items inserted
    let batch_docs: Vec<String> = (0..30)
        .map(|i| format!(r#"{{"pk":"b#{i}","sk":"item"}}"#))
        .collect();
    let inserted = doc
        .insert_documents_batch(&ctx, "us-east-1", "users", &batch_docs)
        .await
        .unwrap();
    assert_eq!(inserted, 30);
    assert_eq!(batch_calls.load(Ordering::SeqCst), 3);

    // Regions & metrics
    let regions = doc.list_databases(&ctx).await.unwrap();
    assert!(regions.contains(&"us-east-1".to_string()));
    assert!(regions.contains(&"ap-northeast-1".to_string()));
    doc.switch_database("ap-northeast-1").await.unwrap();
    assert_eq!(driver.active_region().unwrap(), "ap-northeast-1");
    let metrics = doc.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::DynamoDb);
    assert!(metrics.summary.contains("ap-northeast-1"));

    // Read-Only enforcement
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    assert!(matches!(
        doc.insert_document(&ro_ctx, "us-east-1", "users", r#"{"pk":"x","sk":"y"}"#)
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        doc.insert_documents_batch(
            &ro_ctx,
            "us-east-1",
            "users",
            &[r#"{"pk":"x","sk":"y"}"#.to_string()]
        )
        .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
}

#[tokio::test]
async fn couchdb_driver_e2e_all_docs_mango_rev_head_bulk_and_ro() {
    let dir = tempdir().unwrap();

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        Box::pin(async move {
            // Verify Basic auth header on every call
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            assert!(auth.starts_with("Basic "));

            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => {
                    MockHttpResponse::json(200, json!({ "couchdb": "Welcome", "version": "3.4.1" }))
                }
                ("GET", "/_all_dbs") => {
                    MockHttpResponse::json(200, json!(["_users", "team/orders"]))
                }
                ("POST", "/_dbs_info") => MockHttpResponse::json(
                    200,
                    json!([
                        { "key": "_users", "info": { "db_name": "_users", "doc_count": 3 } },
                        {
                            "key": "team/orders",
                            "info": { "db_name": "team/orders", "doc_count": 55 }
                        }
                    ]),
                ),
                ("GET", p) if p.starts_with("/team%2Forders/_all_docs") => MockHttpResponse::json(
                    200,
                    json!({
                        "total_rows": 2,
                        "rows": [
                            { "id": "d1", "doc": { "_id": "d1", "_rev": "1-aaa", "total": 10 } },
                            { "id": "d2", "doc": { "_id": "d2", "_rev": "1-bbb", "total": 20 } }
                        ]
                    }),
                ),
                ("POST", "/team%2Forders/_find") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    if body.get("bookmark").is_none() {
                        let page1: Vec<Value> = (0..250)
                            .map(|i| {
                                json!({ "_id": format!("m{i}"), "_rev": "1-x", "status": "open" })
                            })
                            .collect();
                        MockHttpResponse::json(
                            200,
                            json!({
                                "docs": page1,
                                "bookmark": "bm-page-2"
                            }),
                        )
                    } else {
                        assert_eq!(
                            body.get("bookmark").and_then(Value::as_str),
                            Some("bm-page-2")
                        );
                        let page2: Vec<Value> = (250..300)
                            .map(|i| {
                                json!({ "_id": format!("m{i}"), "_rev": "1-y", "status": "open" })
                            })
                            .collect();
                        MockHttpResponse::json(
                            200,
                            json!({
                                "docs": page2,
                                "bookmark": "bm-page-3"
                            }),
                        )
                    }
                }
                ("HEAD", "/team%2Forders/inv%2F2026%231") => MockHttpResponse::empty(
                    200,
                    vec![("ETag".to_string(), "\"2-deadbeef\"".to_string())],
                ),
                ("PUT", "/team%2Forders/inv%2F2026%231") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    // Verify HEAD-resolved _rev was injected on replace!
                    if body.get("updated").is_some() {
                        assert_eq!(body["_rev"], "2-deadbeef");
                    }
                    MockHttpResponse::json(
                        201,
                        json!({ "ok": true, "id": "inv/2026#1", "rev": "3-cafe" }),
                    )
                }
                ("DELETE", "/team%2Forders/inv%2F2026%231?rev=2-deadbeef") => {
                    MockHttpResponse::json(
                        200,
                        json!({ "ok": true, "id": "inv/2026#1", "rev": "3-del" }),
                    )
                }
                ("POST", "/team%2Forders/_bulk_docs") => MockHttpResponse::json(
                    201,
                    json!([
                        { "ok": true, "id": "k1", "rev": "1-a" },
                        { "ok": true, "id": "k2", "rev": "1-b" }
                    ]),
                ),
                ("GET", "/_active_tasks") => MockHttpResponse::json(
                    200,
                    json!([{
                        "pid": "<0.42.0>",
                        "type": "indexer",
                        "database": "team/orders",
                        "node": "couchdb@127.0.0.1",
                        "progress": 65,
                        "started_on": 1000,
                        "updated_on": 1005
                    }]),
                ),
                ("GET", "/_node/_local/_stats") => MockHttpResponse::json(
                    200,
                    json!({
                        "couchdb": {
                            "database_reads": { "value": 410 },
                            "database_writes": { "value": 95 },
                            "open_databases": { "value": 2 },
                            "open_os_files": { "value": 6 },
                            "httpd": { "requests": { "value": 512 } },
                            "httpd_status_codes": { "200": { "value": 500 }, "500": { "value": 0 } }
                        }
                    }),
                ),
                _ => MockHttpResponse::json(
                    404,
                    json!({ "error": "not_found", "reason": "missing" }),
                ),
            }
        })
    });

    let (port, _recorded) = spawn_mock_http_server(handler).await;

    // 1. Redacted Debug & plaintext non-loopback refusal
    let remote_bad = CouchDbConnectOptions {
        endpoint_url: "http://couch.prod.internal:5984".to_string(),
        default_database: Some("team/orders".to_string()),
        auth: CouchDbAuth::Basic {
            username: "admin".to_string(),
            password: SecretString::new("CouchTopSecret!"),
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };
    let dbg = format!("{remote_bad:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("CouchTopSecret!"));
    assert!(matches!(
        CouchDbDriver::connect(remote_bad).await,
        Err(CairnError::Tls(_))
    ));

    // 2. Connect & full E2E
    let driver = CouchDbDriver::connect(CouchDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        default_database: Some("team/orders".to_string()),
        auth: CouchDbAuth::Basic {
            username: "admin".to_string(),
            password: SecretString::new("CouchTopSecret!"),
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::CouchDb);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let ping = driver.ping(&ctx).await.unwrap();
    assert_eq!(ping.server_version.as_deref(), Some("Apache CouchDB 3.4.1"));

    let doc = driver.document().unwrap();
    let cols = doc.list_collections(&ctx).await.unwrap();
    assert_eq!(cols.len(), 2);
    assert_eq!(cols[0].name, "team/orders");
    assert_eq!(cols[0].estimated_document_count, Some(55));

    // Empty filter -> _all_docs -> 0600 NDJSON spill
    let all_out = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "team/orders".to_string(),
                collection: "team/orders".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(10),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(all_out.handle.total_items, 2);

    // Non-empty selector -> Mango _find multi-page bookmark pagination (250 + 50 = 300 docs)
    let mango_out = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "team/orders".to_string(),
                collection: "team/orders".to_string(),
                filter_json: r#"{"status":"open"}"#.to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(300),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(mango_out.handle.total_items, 300);
    let last_slice = mango_out.handle.read_slice(299, 1).unwrap();
    assert!(last_slice[0].contains("\"m299\""));

    // CRUD with automatic HEAD ETag `_rev` resolution & percent-encoded db/doc IDs
    let id = doc
        .insert_document(
            &ctx,
            "team/orders",
            "team/orders",
            r#"{"_id":"inv/2026#1","total":50}"#,
        )
        .await
        .unwrap();
    assert_eq!(id, "inv/2026#1");
    assert_eq!(
        doc.replace_document(
            &ctx,
            "team/orders",
            "team/orders",
            r#"{"_id":"inv/2026#1"}"#,
            r#"{"updated":true}"#,
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        doc.delete_document(
            &ctx,
            "team/orders",
            "team/orders",
            r#"{"_id":"inv/2026#1"}"#,
        )
        .await
        .unwrap(),
        1
    );
    let bulk_n = doc
        .insert_documents_batch(
            &ctx,
            "team/orders",
            "team/orders",
            &[
                r#"{"_id":"k1","v":1}"#.to_string(),
                r#"{"_id":"k2","v":2}"#.to_string(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(bulk_n, 2);

    // Active tasks & metrics
    let tasks = doc.list_processes(&ctx).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].state.as_deref(), Some("65%"));
    let metrics = doc.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::CouchDb);
    assert!(metrics.summary.contains("3.4.1"));

    // Read-Only enforcement
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    assert!(matches!(
        doc.insert_document(&ro_ctx, "team/orders", "team/orders", r#"{"a":1}"#)
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        doc.delete_document(&ro_ctx, "team/orders", "team/orders", r#"{"_id":"d1"}"#)
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
}

async fn spawn_mock_memcached_server(support_metadump: bool) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_srv = Arc::clone(&recorded);

    let store = Arc::new(Mutex::new(HashMap::from([
        ("user:100".to_string(), (0u32, b"alice".to_vec())),
        ("user:200".to_string(), (0u32, b"bob".to_vec())),
        ("bin:blob".to_string(), (7u32, vec![0xff, 0x00, 0xfe, 0xab])),
    ])));

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let log = Arc::clone(&recorded_srv);
            let data = Arc::clone(&store);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let cmd = line.trim_end_matches(['\r', '\n']).to_string();
                    if cmd.is_empty() {
                        continue;
                    }
                    log.lock().unwrap().push(cmd.clone());

                    if cmd == "quit" {
                        break;
                    } else if cmd == "version" {
                        let _ = write_half.write_all(b"VERSION 1.6.28\r\n").await;
                    } else if cmd == "lru_crawler metadump all" {
                        if support_metadump {
                            let resp = "key=user%3A100 exp=-1 la=1700000000 cas=1 fetch=yes cls=1 size=64\r\n\
                                        key=user%3A200 exp=2100000000 la=1700000000 cas=2 fetch=yes cls=1 size=64\r\n\
                                        key=bin%3Ablob exp=-1 la=1700000000 cas=3 fetch=yes cls=1 size=64\r\n\
                                        END\r\n";
                            let _ = write_half.write_all(resp.as_bytes()).await;
                        } else {
                            let _ = write_half.write_all(b"ERROR\r\n").await;
                        }
                    } else if cmd == "stats items" {
                        let resp = "STAT items:1:number 2\r\nEND\r\n";
                        let _ = write_half.write_all(resp.as_bytes()).await;
                    } else if cmd == "stats cachedump 1 0" {
                        let resp = "ITEM legacy:a [5 b; 0 s]\r\n\
                                    ITEM legacy:b [3 b; 2100000000 s]\r\n\
                                    END\r\n";
                        let _ = write_half.write_all(resp.as_bytes()).await;
                    } else if cmd == "stats" {
                        let resp = "STAT version 1.6.28\r\n\
                                    STAT uptime 7200\r\n\
                                    STAT curr_connections 12\r\n\
                                    STAT curr_items 3\r\n\
                                    STAT total_items 50\r\n\
                                    STAT bytes 1024\r\n\
                                    STAT limit_maxbytes 67108864\r\n\
                                    STAT get_hits 90\r\n\
                                    STAT get_misses 10\r\n\
                                    STAT evictions 2\r\n\
                                    STAT cmd_get 100\r\n\
                                    STAT cmd_set 25\r\n\
                                    END\r\n";
                        let _ = write_half.write_all(resp.as_bytes()).await;
                    } else if let Some(rest) = cmd
                        .strip_prefix("gets ")
                        .or_else(|| cmd.strip_prefix("get "))
                    {
                        let is_gets = cmd.starts_with("gets ");
                        let mut out = Vec::new();
                        for key in rest.split_whitespace() {
                            if let Some((flags, bytes)) = data.lock().unwrap().get(key).cloned() {
                                let hdr = if is_gets {
                                    format!("VALUE {key} {flags} {} 42\r\n", bytes.len())
                                } else {
                                    format!("VALUE {key} {flags} {}\r\n", bytes.len())
                                };
                                out.extend_from_slice(hdr.as_bytes());
                                out.extend_from_slice(&bytes);
                                out.extend_from_slice(b"\r\n");
                            }
                        }
                        out.extend_from_slice(b"END\r\n");
                        let _ = write_half.write_all(&out).await;
                    } else if cmd.starts_with("set ") {
                        let parts: Vec<&str> = cmd.split_whitespace().collect();
                        let key = parts[1].to_string();
                        let flags: u32 = parts[2].parse().unwrap_or(0);
                        let bytes: usize = parts[4].parse().unwrap_or(0);
                        let mut buf = vec![0u8; bytes + 2];
                        if reader.read_exact(&mut buf).await.is_err() {
                            break;
                        }
                        data.lock()
                            .unwrap()
                            .insert(key, (flags, buf[..bytes].to_vec()));
                        let _ = write_half.write_all(b"STORED\r\n").await;
                    } else if let Some(rest) = cmd.strip_prefix("touch ") {
                        let key = rest.split_whitespace().next().unwrap_or("");
                        let exists = data.lock().unwrap().contains_key(key);
                        let reply: &[u8] = if exists {
                            b"TOUCHED\r\n"
                        } else {
                            b"NOT_FOUND\r\n"
                        };
                        let _ = write_half.write_all(reply).await;
                    } else if let Some(rest) = cmd.strip_prefix("delete ") {
                        let key = rest.trim();
                        let removed = data.lock().unwrap().remove(key).is_some();
                        let reply: &[u8] = if removed {
                            b"DELETED\r\n"
                        } else {
                            b"NOT_FOUND\r\n"
                        };
                        let _ = write_half.write_all(reply).await;
                    } else if cmd.starts_with("flush_all") {
                        data.lock().unwrap().clear();
                        let _ = write_half.write_all(b"OK\r\n").await;
                    } else {
                        let _ = write_half.write_all(b"ERROR\r\n").await;
                    }
                    let _ = write_half.flush().await;
                }
            });
        }
    });

    (port, recorded)
}

#[tokio::test]
async fn memcached_driver_e2e_metadump_cachedump_fallback_crud_smuggling_and_ro() {
    // 1. Unit checks: strict key validation against ASCII command smuggling & 30-day exptime
    assert!(validate_memcached_key("valid:key/1_a").is_ok());
    assert!(validate_memcached_key("").is_err());
    assert!(validate_memcached_key("has space").is_err());
    assert!(validate_memcached_key("evil\r\nflush_all").is_err());
    assert!(validate_memcached_key("evil\nset k 0 0 1").is_err());
    assert!(validate_memcached_key("evil\0key").is_err());
    assert!(validate_memcached_key("tab\tkey").is_err());
    assert!(validate_memcached_key("ctrl\x07key").is_err());
    assert!(validate_memcached_key(&"a".repeat(251)).is_err());
    assert_eq!(encode_memcached_exptime(None, 1_700_000_000).unwrap(), 0);
    assert_eq!(
        encode_memcached_exptime(Some(120), 1_700_000_000).unwrap(),
        120
    );
    assert_eq!(
        encode_memcached_exptime(Some(3_000_000), 1_700_000_000).unwrap(),
        1_703_000_000
    );
    assert!(encode_memcached_exptime(Some(0), 1_700_000_000).is_err());
    assert!(glob_matches("user:*", "user:100"));
    assert!(!glob_matches("user:*", "bin:blob"));

    // 2. Live E2E with `lru_crawler metadump all`
    let (port, recorded) = spawn_mock_memcached_server(true).await;
    let driver = MemcachedDriver::connect(MemcachedConnectOptions {
        host: "127.0.0.1".to_string(),
        port,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::Memcached);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert_eq!(health.server_version.as_deref(), Some("Memcached 1.6.28"));

    let kv = driver.key_value().unwrap();
    assert_eq!(
        kv.topology_info(&ctx).await.unwrap(),
        KvTopology::Standalone
    );

    // Cursor-paginated scan with glob filter
    let p1 = kv
        .scan_keys_with_token(&ctx, None, Some("user:*"), 1, ":")
        .await
        .unwrap();
    assert_eq!(p1.keys.len(), 1);
    assert_eq!(p1.keys[0].key, "user:100");
    assert_eq!(p1.next_cursor, 1);
    assert_eq!(p1.next_cursor_token.as_deref(), Some("1"));

    let p2 = kv
        .scan_keys_with_token(
            &ctx,
            p1.next_cursor_token.as_deref(),
            Some("user:*"),
            1,
            ":",
        )
        .await
        .unwrap();
    assert_eq!(p2.keys.len(), 1);
    assert_eq!(p2.keys[0].key, "user:200");
    assert!(p2.keys[0].ttl_seconds.is_some());
    assert_eq!(p2.next_cursor, 0);
    assert!(p2.next_cursor_token.is_none());

    // UTF-8 string value & non-UTF-8 binary value inspection
    let str_val = kv.get_value(&ctx, "user:100").await.unwrap();
    assert_eq!(str_val.payload_json, "\"alice\"");
    let bin_val = kv.get_value(&ctx, "bin:blob").await.unwrap();
    let bin_json: Value = serde_json::from_str(&bin_val.payload_json).unwrap();
    assert_eq!(bin_json["encoding"], "base64");
    assert_eq!(bin_json["flags"], 7);
    assert_eq!(bin_json["cas"], 42);

    // CRUD: set_value, update_ttl, delete_keys
    kv.set_value(&ctx, "session:42", KvValueType::String, "\"ok\"", Some(60))
        .await
        .unwrap();
    assert_eq!(
        kv.get_value(&ctx, "session:42").await.unwrap().payload_json,
        "\"ok\""
    );
    assert!(kv.update_ttl(&ctx, "session:42", Some(300)).await.unwrap());
    assert_eq!(
        kv.delete_keys(&ctx, &["session:42".to_string(), "missing:key".to_string()])
            .await
            .unwrap(),
        1
    );

    // CRLF smuggling in key MUST fail before touching the wire!
    let cmds_before = recorded.lock().unwrap().len();
    assert!(matches!(
        kv.get_value(&ctx, "bad\r\nflush_all").await,
        Err(CairnError::InvalidInput(_))
    ));
    assert!(matches!(
        kv.set_value(&ctx, "bad key", KvValueType::String, "\"v\"", None)
            .await,
        Err(CairnError::InvalidInput(_))
    ));
    assert!(matches!(
        kv.delete_keys(&ctx, &["user:100".to_string(), "bad\nkey".to_string()])
            .await,
        Err(CairnError::InvalidInput(_))
    ));
    assert_eq!(
        recorded.lock().unwrap().len(),
        cmds_before,
        "smuggled keys must NEVER be transmitted over TCP"
    );

    // Server metrics (hit ratio = 90 / 100 = 90.00%)
    let metrics = kv.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::Memcached);
    assert_eq!(
        metrics
            .metrics
            .iter()
            .find(|m| m.key == "cache_hit_ratio")
            .map(|m| m.value.as_str()),
        Some("90.00")
    );

    // FLUSH_ALL requires confirmation in RW mode
    assert!(matches!(
        kv.execute_command(&ctx, &["FLUSH_ALL".to_string()]).await,
        Err(CairnError::ConfirmationRequired(_))
    ));
    let mut confirmed_ctx = ctx.clone();
    confirmed_ctx.confirmed_dangerous = true;
    let flush_out = kv
        .execute_command(&confirmed_ctx, &["FLUSH_ALL".to_string()])
        .await
        .unwrap();
    assert_eq!(flush_out.reply_text, "OK");

    // Read-Only allowlist enforcement
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    assert!(kv
        .execute_command(&ro_ctx, &["VERSION".to_string()])
        .await
        .is_ok());
    assert!(kv
        .execute_command(&ro_ctx, &["STATS".to_string()])
        .await
        .is_ok());
    assert!(kv
        .execute_command(
            &ro_ctx,
            &[
                "LRU_CRAWLER".to_string(),
                "METADUMP".to_string(),
                "all".to_string()
            ]
        )
        .await
        .is_ok());
    assert!(matches!(
        kv.execute_command(&ro_ctx, &["LRU_CRAWLER".to_string(), "DISABLE".to_string()])
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        kv.execute_command(&ro_ctx, &["STATS".to_string(), "RESET".to_string()])
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        kv.execute_command(
            &ro_ctx,
            &["SET".to_string(), "k".to_string(), "v".to_string()]
        )
        .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        kv.execute_command(&ro_ctx, &["FLUSH_ALL".to_string()])
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        kv.set_value(&ro_ctx, "k", KvValueType::String, "\"v\"", None)
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));

    // 3. Fallback test when server rejects `lru_crawler metadump all` -> uses `stats cachedump`
    let (legacy_port, _) = spawn_mock_memcached_server(false).await;
    let legacy_driver = MemcachedDriver::connect(MemcachedConnectOptions {
        host: "127.0.0.1".to_string(),
        port: legacy_port,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: true,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();
    let legacy_page = legacy_driver
        .key_value()
        .unwrap()
        .scan_keys(&ro_ctx, 0, None, 10)
        .await
        .unwrap();
    assert_eq!(legacy_page.keys.len(), 2);
    assert_eq!(legacy_page.keys[0].key, "legacy:a");
    assert_eq!(legacy_page.keys[1].key, "legacy:b");
    assert!(legacy_page.keys[1].ttl_seconds.is_some());
}

#[test]
fn round5_http_utf8_error_preview_and_https_port_upgrade() {
    // 1. Multi-byte UTF-8 error body > 512 bytes must NEVER panic on char boundary
    let jp_body = "日本語エラー詳細🦀".repeat(60);
    assert!(jp_body.len() > MAX_ERROR_BODY_PREVIEW_BYTES);
    let truncated = truncate_utf8_preview(&jp_body, MAX_ERROR_BODY_PREVIEW_BYTES);
    assert!(truncated.len() <= MAX_ERROR_BODY_PREVIEW_BYTES);
    assert!(jp_body.is_char_boundary(truncated.len()));

    let preview = error_body_preview(&jp_body);
    assert!(preview.ends_with("..."));
    assert!(preview.len() <= MAX_ERROR_BODY_PREVIEW_BYTES + 3);

    // 2. Explicit port detection & default 80 -> 443 HTTPS upgrade
    assert!(!url_has_explicit_port("http://db.example.com/api"));
    assert!(url_has_explicit_port("http://db.example.com:8080/api"));
    assert!(!url_has_explicit_port("http://[::1]/api"));
    assert!(url_has_explicit_port("http://[::1]:9200/api"));

    let (mut implicit_cfg, _) = HttpClientConfig::from_url("http://db.example.com").unwrap();
    upgrade_to_https_if_requested(&mut implicit_cfg, "http://db.example.com", true);
    assert_eq!(implicit_cfg.scheme, HttpScheme::Https);
    assert_eq!(implicit_cfg.port, 443);

    let (mut explicit_cfg, _) = HttpClientConfig::from_url("http://db.example.com:8080").unwrap();
    upgrade_to_https_if_requested(&mut explicit_cfg, "http://db.example.com:8080", true);
    assert_eq!(explicit_cfg.scheme, HttpScheme::Https);
    assert_eq!(explicit_cfg.port, 8080);
}

#[tokio::test]
async fn round5_couchdb_design_local_paths_validation_all_docs_paging_and_bookmark_skip() {
    // 1. _design/ and _local/ preserve literal slash while encoding suffix; raw control bytes fail
    assert_eq!(
        encode_couchdb_doc_id_path("_design/views").unwrap(),
        "_design/views"
    );
    assert_eq!(
        encode_couchdb_doc_id_path("_design/my views/v1").unwrap(),
        "_design/my%20views%2Fv1"
    );
    assert_eq!(
        encode_couchdb_doc_id_path("_local/checkpoint#1").unwrap(),
        "_local/checkpoint%231"
    );
    assert_eq!(
        encode_couchdb_doc_id_path("inv/2026#1").unwrap(),
        "inv%2F2026%231"
    );

    for bad_id in [
        "",
        "\nfoo\n",
        "foo\r\nbar",
        "   ",
        ".",
        "..",
        "_design/",
        "_local/..",
    ] {
        let res = validate_couchdb_doc_id(bad_id);
        assert!(
            matches!(res, Err(CairnError::InvalidInput(_))),
            "expected CouchDB doc id `{bad_id:?}` to be rejected"
        );
    }
    for bad_db in ["", " mydb", "mydb ", "db\n", "..", "a..b"] {
        let res = validate_couchdb_db_name(bad_db);
        assert!(
            matches!(res, Err(CairnError::InvalidInput(_))),
            "expected CouchDB db name `{bad_db:?}` to be rejected"
        );
    }

    // 2. Mango bookmark strips `skip` on subsequent pages
    let spec = DocumentQuerySpec {
        database: "orders".to_string(),
        collection: "orders".to_string(),
        filter_json: r#"{"selector":{"status":"open"},"skip":10}"#.to_string(),
        projection_json: None,
        sort_json: None,
        limit: Some(50),
        max_time_ms: None,
    };
    let page1 = build_couchdb_mango_body(&spec, 50, None).unwrap();
    assert_eq!(page1.get("skip").and_then(Value::as_u64), Some(10));
    let page2 = build_couchdb_mango_body(&spec, 50, Some("bm-2")).unwrap();
    assert!(page2.get("skip").is_none());
    assert_eq!(page2.get("bookmark").and_then(Value::as_str), Some("bm-2"));

    // 3. Live mock E2E: _design/ PUT path, limit == Some(0), multi-page _all_docs, and UTF-8 500
    let dir = tempdir().unwrap();
    let all_docs_calls = Arc::new(AtomicUsize::new(0));
    let all_docs_calls_srv = Arc::clone(&all_docs_calls);
    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let all_docs_calls = Arc::clone(&all_docs_calls_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => {
                    MockHttpResponse::json(200, json!({ "couchdb": "Welcome", "version": "3.4.1" }))
                }
                ("PUT", "/orders/_design/views") => MockHttpResponse::json(
                    201,
                    json!({ "ok": true, "id": "_design/views", "rev": "1-ddoc" }),
                ),
                ("GET", p) if p.starts_with("/orders/_all_docs") => {
                    let call_idx = all_docs_calls.fetch_add(1, Ordering::SeqCst);
                    if call_idx == 0 {
                        assert!(p.contains("limit=251"), "unexpected page 1 path: {p}");
                        let rows: Vec<Value> = (0..251)
                            .map(|i| {
                                let id = format!("doc-{i:04}");
                                json!({ "id": id, "key": id, "doc": { "_id": id, "n": i } })
                            })
                            .collect();
                        MockHttpResponse::json(200, json!({ "total_rows": 260, "rows": rows }))
                    } else {
                        assert!(
                            p.contains("startkey_docid=doc-0250"),
                            "expected startkey_docid=doc-0250 on page 2, got: {p}"
                        );
                        let rows: Vec<Value> = (250..260)
                            .map(|i| {
                                let id = format!("doc-{i:04}");
                                json!({ "id": id, "key": id, "doc": { "_id": id, "n": i } })
                            })
                            .collect();
                        MockHttpResponse::json(200, json!({ "total_rows": 260, "rows": rows }))
                    }
                }
                ("GET", "/utf8err/_all_docs?include_docs=true&limit=10") => MockHttpResponse {
                    status: 500,
                    reason: "Internal Server Error",
                    headers: vec![("Content-Type".to_string(), "text/plain".to_string())],
                    body: "サーバーエラー詳細🦀".repeat(50).into_bytes(),
                },
                _ => MockHttpResponse::json(404, json!({ "error": "not_found" })),
            }
        })
    });

    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = CouchDbDriver::connect(CouchDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        default_database: Some("orders".to_string()),
        auth: CouchDbAuth::None,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let doc = driver.document().unwrap();

    // Design document PUT preserves literal `/` after `_design/`
    let ddoc_id = doc
        .insert_document(
            &ctx,
            "orders",
            "orders",
            r#"{"_id":"_design/views","views":{}}"#,
        )
        .await
        .unwrap();
    assert_eq!(ddoc_id, "_design/views");

    // limit: Some(0) returns 0 docs without sending any `_all_docs` request
    let zero_out = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "orders".to_string(),
                collection: "orders".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(0),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(zero_out.handle.total_items, 0);
    assert_eq!(all_docs_calls.load(Ordering::SeqCst), 0);

    // limit: None paginates `_all_docs` cleanly across 2 pages (250 + 10 = 260 docs)
    let paged = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "orders".to_string(),
                collection: "orders".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(paged.handle.total_items, 260);
    assert_eq!(all_docs_calls.load(Ordering::SeqCst), 2);

    // Non-JSON >512B UTF-8 error body returns CairnError::Protocol without panicking
    let err = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "utf8err".to_string(),
                collection: "utf8err".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(10),
                max_time_ms: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CairnError::Protocol(_)));
}

#[tokio::test]
async fn round5_dynamodb_recursive_typed_codec_precision_sets_filter_limit_and_key_immutability() {
    // 1. Recursive typed AttributeValue validation rejects plain nested M/L & empty sets
    let plain_map = json!({ "M": { "name": "alice" } });
    let plain_list = json!({ "L": [1, 2, 3] });
    let typed_map = json!({ "M": { "name": { "S": "alice" } } });
    let typed_list = json!({ "L": [{ "N": "1" }, { "S": "two" }] });
    assert!(!is_typed_attribute_value(&plain_map));
    assert!(!is_typed_attribute_value(&plain_list));
    assert!(is_typed_attribute_value(&typed_map));
    assert!(is_typed_attribute_value(&typed_list));
    assert!(!is_typed_attribute_value(&json!({ "SS": [] })));
    assert!(!is_typed_attribute_value(&json!({ "NS": [] })));
    assert!(!is_typed_attribute_value(&json!({ "BS": [] })));
    assert!(!is_typed_attribute_value(&json!({ "N": "north" })));
    assert!(is_valid_dynamodb_number_str("12345678901234567890.12345"));
    assert!(!is_valid_dynamodb_number_str("NaN"));

    // Plain JSON object whose single field looks like `{"M": {"name": "alice"}}` is properly encoded
    let plain_nested = json!({ "payload": { "M": { "name": "alice" } } });
    let encoded_nested = encode_dynamodb_item(plain_nested.as_object().unwrap()).unwrap();
    assert_eq!(
        encoded_nested["payload"]["M"]["M"]["M"]["name"]["S"],
        "alice"
    );

    // 2. >15-char number precision round-trips cleanly via {"$number": "..."} without corrupting to S
    let big_n = json!({ "N": "12345678901234567890.12345" });
    let decoded_big = decode_attribute_value(&big_n);
    assert_eq!(
        decoded_big,
        json!({ "$number": "12345678901234567890.12345" })
    );
    let reencoded_big = encode_attribute_value(&decoded_big).unwrap();
    assert_eq!(reencoded_big, big_n);

    // 3. Empty $stringSet / $numberSet / $binarySet rejected before wire
    for empty_set in [
        json!({ "$stringSet": [] }),
        json!({ "$numberSet": [] }),
        json!({ "$binarySet": [] }),
    ] {
        assert!(matches!(
            encode_attribute_value(&empty_set),
            Err(CairnError::InvalidInput(_))
        ));
    }

    // 4. FilterExpression omits DynamoDB pre-filter `Limit`, and array projection avoids #p0 clash
    let schema = vec![
        DynamoKeyAttr {
            attribute_name: "pk".to_string(),
            key_type: "HASH".to_string(),
        },
        DynamoKeyAttr {
            attribute_name: "sk".to_string(),
            key_type: "RANGE".to_string(),
        },
    ];
    let filtered_json = json!({
        "FilterExpression": "#p0 = :v",
        "ExpressionAttributeNames": { "#p0": "status" },
        "ExpressionAttributeValues": { ":v": "active" }
    })
    .to_string();
    let filtered_req = build_dynamodb_find_request(
        "users",
        &DocumentQuerySpec {
            database: "us-east-1".to_string(),
            collection: "users".to_string(),
            filter_json: filtered_json,
            projection_json: Some(r#"["pk","name"]"#.to_string()),
            sort_json: None,
            limit: Some(10),
            max_time_ms: None,
        },
        &schema,
        None,
        Some(10),
    )
    .unwrap();
    assert!(filtered_req.body.get("Limit").is_none());
    assert_eq!(
        filtered_req.body["ExpressionAttributeNames"]["#p0"],
        "status"
    );
    assert!(filtered_req.body.get("ProjectionExpression").is_some());

    // 5. Live mock E2E: limit == Some(0), repeated LastEvaluatedKey termination, key immutability
    let dir = tempdir().unwrap();
    let scan_calls = Arc::new(AtomicUsize::new(0));
    let scan_calls_srv = Arc::clone(&scan_calls);
    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let scan_calls = Arc::clone(&scan_calls_srv);
        Box::pin(async move {
            let target = req.headers.get("x-amz-target").cloned().unwrap_or_default();
            match target.as_str() {
                "DynamoDB_20120810.ListTables" => {
                    MockHttpResponse::json(200, json!({ "TableNames": ["users"] }))
                }
                "DynamoDB_20120810.DescribeTable" => MockHttpResponse::json(
                    200,
                    json!({
                        "Table": {
                            "TableName": "users",
                            "KeySchema": [
                                { "AttributeName": "pk", "KeyType": "HASH" },
                                { "AttributeName": "sk", "KeyType": "RANGE" }
                            ]
                        }
                    }),
                ),
                "DynamoDB_20120810.Scan" => {
                    scan_calls.fetch_add(1, Ordering::SeqCst);
                    // Intentionally repeat the exact same LastEvaluatedKey to test loop guard
                    MockHttpResponse::json(
                        200,
                        json!({
                            "Items": [{ "pk": { "S": "u#1" }, "sk": { "S": "a" } }],
                            "LastEvaluatedKey": { "pk": { "S": "u#1" }, "sk": { "S": "a" } }
                        }),
                    )
                }
                "DynamoDB_20120810.PutItem" => MockHttpResponse::json(200, json!({})),
                _ => MockHttpResponse::json(400, json!({ "__type": "UnknownOperationException" })),
            }
        })
    });

    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = DynamoDbDriver::connect(DynamoDbConnectOptions {
        region: "us-east-1".to_string(),
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: Some(SecretString::new("")),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let doc = driver.document().unwrap();

    // limit: Some(0) returns 0 docs without calling Scan
    let zero = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "us-east-1".to_string(),
                collection: "users".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(0),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(zero.handle.total_items, 0);
    assert_eq!(scan_calls.load(Ordering::SeqCst), 0);

    // Repeating LastEvaluatedKey breaks on page 2 instead of looping 500 times
    let bounded = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "us-east-1".to_string(),
                collection: "users".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(scan_calls.load(Ordering::SeqCst), 2);
    assert_eq!(bounded.handle.total_items, 2);

    // replace_document rejects mutating primary key attributes
    let key_mutate = doc
        .replace_document(
            &ctx,
            "us-east-1",
            "users",
            r#"{"pk":"u#1","sk":"a"}"#,
            r#"{"pk":"u#2","sk":"a","role":"admin"}"#,
        )
        .await;
    assert!(matches!(key_mutate, Err(CairnError::InvalidInput(_))));
}

#[tokio::test]
async fn round5_elasticsearch_validation_dsl_clamping_zero_limit_and_multi_task_cancel() {
    // 1. Strict index, doc id, and task id validation
    assert!(validate_es_index("orders-2026.01").is_ok());
    let bad_indices = [
        "", ".", "..", "a..b", "_all", "-idx", "+idx", "logs*", "a,b", " orders ", "idx\n", "a/b",
    ];
    for bad_idx in bad_indices {
        let res = validate_es_index(bad_idx);
        assert!(
            matches!(res, Err(CairnError::InvalidInput(_))),
            "expected ES index `{bad_idx:?}` to be rejected"
        );
    }

    assert!(validate_es_doc_id("doc/with space#1").is_ok());
    for bad_id in [
        "",
        ".",
        "..",
        "../secret",
        "a/../b",
        "a\\..\\b",
        "a/..",
        " id ",
        "\nid\n",
    ] {
        let res = validate_es_doc_id(bad_id);
        assert!(
            matches!(res, Err(CairnError::InvalidInput(_))),
            "expected ES doc id `{bad_id:?}` to be rejected"
        );
    }

    assert!(validate_es_task_id("node_1:777").is_ok());
    for bad_task in ["", "../_all", "n1:abc", "n1:1/extra", ":123", "n1:"] {
        let res = validate_es_task_id(bad_task);
        assert!(
            matches!(res, Err(CairnError::InvalidInput(_))),
            "expected ES task id `{bad_task:?}` to be rejected"
        );
    }

    // 2. Plain field filter `{"size":"large"}` is NOT misclassified as Query DSL
    let plain_spec = DocumentQuerySpec {
        database: "c".to_string(),
        collection: "items".to_string(),
        filter_json: r#"{"size":"large"}"#.to_string(),
        projection_json: None,
        sort_json: None,
        limit: None,
        max_time_ms: None,
    };
    let plain_body = build_es_search_body(&plain_spec).unwrap();
    assert_eq!(plain_body["size"], 100);
    assert_eq!(
        plain_body["query"]["bool"]["filter"][0]["term"]["size"],
        "large"
    );

    // 3. Raw DSL `from` + `size` clamped against 10,000 result window
    let clamped = build_es_search_body(&DocumentQuerySpec {
        database: "c".to_string(),
        collection: "items".to_string(),
        filter_json: r#"{"query":{"match_all":{}},"from":9950,"size":500}"#.to_string(),
        projection_json: None,
        sort_json: None,
        limit: None,
        max_time_ms: None,
    })
    .unwrap();
    assert_eq!(clamped["from"], 9950);
    assert_eq!(clamped["size"], 50);

    let bad_from = build_es_search_body(&DocumentQuerySpec {
        database: "c".to_string(),
        collection: "items".to_string(),
        filter_json: r#"{"query":{"match_all":{}},"from":10000,"size":10}"#.to_string(),
        projection_json: None,
        sort_json: None,
        limit: None,
        max_time_ms: None,
    });
    assert!(matches!(bad_from, Err(CairnError::InvalidInput(_))));

    // 4. Case-insensitive X-Opaque-Id matches ALL parent + shard subtasks
    let tasks_resp = json!({
        "nodes": {
            "n1": {
                "tasks": {
                    "n1:10": { "headers": { "x-opaque-id": "req-abc" } },
                    "n1:11": { "headers": { "X-Opaque-Id": "req-abc" } },
                    "n1:12": { "headers": { "X-Opaque-Id": "other" } }
                }
            }
        }
    });
    let matched = find_es_task_ids_by_opaque_id(&tasks_resp, "req-abc");
    assert_eq!(matched.len(), 2);
    assert!(matched.contains(&"n1:10".to_string()));
    assert!(matched.contains(&"n1:11".to_string()));

    // 5. Live mock E2E: limit == Some(0), kill_process task validation, UTF-8 500 error body
    let dir = tempdir().unwrap();
    let search_calls = Arc::new(AtomicUsize::new(0));
    let search_calls_srv = Arc::clone(&search_calls);
    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let search_calls = Arc::clone(&search_calls_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => MockHttpResponse::json(
                    200,
                    json!({ "name": "n1", "cluster_name": "c", "version": { "number": "8.15.0" } }),
                ),
                ("POST", "/orders/_search") => {
                    search_calls.fetch_add(1, Ordering::SeqCst);
                    MockHttpResponse::json(200, json!({ "hits": { "hits": [] } }))
                }
                ("POST", "/utf8err/_search") => MockHttpResponse {
                    status: 500,
                    reason: "Internal Server Error",
                    headers: vec![("Content-Type".to_string(), "text/plain".to_string())],
                    body: "検索エラー詳細🦀".repeat(60).into_bytes(),
                },
                _ => MockHttpResponse::json(404, json!({ "error": "not_found" })),
            }
        })
    });

    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = ElasticsearchDriver::connect(ElasticsearchConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        auth: ElasticsearchAuth::None,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let doc = driver.document().unwrap();

    let zero = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "c".to_string(),
                collection: "orders".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(0),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(zero.handle.total_items, 0);
    assert_eq!(search_calls.load(Ordering::SeqCst), 0);

    assert!(matches!(
        doc.kill_process(&ctx, "../_all").await,
        Err(CairnError::InvalidInput(_))
    ));

    let err = doc
        .execute_find(
            &ctx,
            DocumentQuerySpec {
                database: "c".to_string(),
                collection: "utf8err".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(10),
                max_time_ms: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CairnError::Protocol(_)));
}

#[tokio::test]
async fn round5_memcached_error_pool_drop_single_line_stats_and_metadump_error_propagation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let conn_count = Arc::new(AtomicUsize::new(0));
    let conn_count_srv = Arc::clone(&conn_count);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            conn_count_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let cmd = line.trim_end_matches(['\r', '\n']);
                    if cmd == "version" {
                        let _ = write_half.write_all(b"VERSION 1.6.28\r\n").await;
                    } else if cmd == "stats reset" {
                        let _ = write_half.write_all(b"RESET\r\n").await;
                    } else if cmd == "stats detail on" {
                        let _ = write_half.write_all(b"OK\r\n").await;
                    } else if cmd == "gets broken_key" {
                        // Send malformed VALUE header + trailing junk to simulate stream corruption
                        let _ = write_half
                            .write_all(b"VALUE broken_key bad\r\nSTALE\r\n")
                            .await;
                    } else if cmd == "gets healthy_key" {
                        let _ = write_half
                            .write_all(b"VALUE healthy_key 0 2 1\r\nok\r\nEND\r\n")
                            .await;
                    } else if cmd == "lru_crawler metadump all" {
                        // Drop socket mid-command so transport error propagates instead of hanging
                        break;
                    } else {
                        let _ = write_half.write_all(b"ERROR\r\n").await;
                    }
                    let _ = write_half.flush().await;
                }
            });
        }
    });

    let driver = MemcachedDriver::connect(MemcachedConnectOptions {
        host: "127.0.0.1".to_string(),
        port,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        connect_timeout_ms: Some(2_000),
        io_timeout_ms: Some(2_000),
    })
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let kv = driver.key_value().unwrap();
    assert_eq!(conn_count.load(Ordering::SeqCst), 1);

    // 1. Single-line `STATS RESET` and `STATS DETAIL ON` return immediately without hanging
    let started = std::time::Instant::now();
    let reset_out = kv
        .execute_command(&ctx, &["STATS".to_string(), "RESET".to_string()])
        .await
        .unwrap();
    assert_eq!(reset_out.reply_text, "RESET");
    let detail_args = vec!["STATS".to_string(), "DETAIL".to_string(), "ON".to_string()];
    let detail_out = kv.execute_command(&ctx, &detail_args).await.unwrap();
    assert_eq!(detail_out.reply_text, "OK");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "single-line STATS replies must not hang waiting for END"
    );

    // 2. Protocol error drops poisoned socket under lock; next call reconnects cleanly
    assert!(matches!(
        kv.get_value(&ctx, "broken_key").await,
        Err(CairnError::Protocol(_))
    ));
    let healthy = kv.get_value(&ctx, "healthy_key").await.unwrap();
    assert_eq!(healthy.payload_json, "\"ok\"");
    assert_eq!(conn_count.load(Ordering::SeqCst), 2);

    // 3. Transport disconnect during `metadump` propagates Network error immediately
    let scan_err = kv.scan_keys(&ctx, 0, None, 10).await.unwrap_err();
    assert!(matches!(scan_err, CairnError::Network(_)));
}
