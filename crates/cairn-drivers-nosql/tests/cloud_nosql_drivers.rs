#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use cairn_core::cloud_auth::{CloudAuthConfig, CloudAuthMode, CloudProvider, GcpAdcCredentials};
use cairn_core::http_client::{hmac_sha256, percent_encode_query_component};
use cairn_core::tls::TlsConfig;
use cairn_core::{
    CairnError, ConnectionConfig, CredentialKind, CredentialProvider, DataSourceDriver,
    DocumentDriver, DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext,
    MemoryCredentialProvider, Paradigm, SecretString,
};
use cairn_drivers_nosql::{
    build_cosmos_aad_auth, build_cosmos_master_key_auth, build_cosmos_query_payload,
    build_firestore_structured_query, ext_json_to_firestore_fields, ext_json_to_firestore_value,
    extract_cosmos_partition_key_header, firestore_document_to_ext_json,
    firestore_value_to_ext_json, format_rfc1123_date_from_unix_secs, resolve_cosmos_auth,
    resolve_firestore_auth, CosmosDbAuth, CosmosDbConnectOptions, CosmosDbDriver,
    CosmosDocumentMutation, FirestoreAuth, FirestoreConnectOptions, FirestoreDocumentMutation,
    FirestoreDriver, COSMOS_API_VERSION, DEFAULT_FIRESTORE_DATABASE, GCP_DATASTORE_SCOPE,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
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

    fn json_with_headers(status: u16, value: Value, mut headers: Vec<(String, String)>) -> Self {
        let body = serde_json::to_vec(&value).unwrap();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        Self {
            status,
            reason: status_reason(status),
            headers,
            body,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            reason: status_reason(status),
            headers: Vec::new(),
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
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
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

fn make_ctx(read_only: bool, env: EnvironmentTag) -> ExecutionContext {
    ExecutionContext::new(Uuid::new_v4(), env, read_only)
}

// ===========================================================================
// Azure Cosmos DB Unit Tests
// ===========================================================================

#[test]
fn cosmos_rfc1123_date_formatting_matches_reference_dates() {
    assert_eq!(
        format_rfc1123_date_from_unix_secs(0),
        "Thu, 01 Jan 1970 00:00:00 GMT"
    );
    // Microsoft Cosmos DB REST API documentation reference timestamp:
    // 2017-04-27T00:51:12Z -> unix 1493254272
    assert_eq!(
        format_rfc1123_date_from_unix_secs(1_493_254_272),
        "Thu, 27 Apr 2017 00:51:12 GMT"
    );
    // Leap day 2024-02-29T12:34:56Z -> unix 1709210096
    assert_eq!(
        format_rfc1123_date_from_unix_secs(1_709_210_096),
        "Thu, 29 Feb 2024 12:34:56 GMT"
    );
}

#[test]
fn cosmos_master_key_hmac_sha256_and_aad_headers_match_spec() {
    let raw_key = b"cairn-cosmos-test-master-key-bytes-32!!";
    let key_b64 = base64::engine::general_purpose::STANDARD.encode(raw_key);
    let secret_key = SecretString::new(key_b64);

    let date = "Thu, 27 Apr 2017 00:51:12 GMT";
    let header =
        build_cosmos_master_key_auth("GET", "dbs", "dbs/ToDoList", date, &secret_key).unwrap();

    let expected_payload = "get\ndbs\ndbs/ToDoList\nthu, 27 apr 2017 00:51:12 gmt\n\n";
    let expected_mac = hmac_sha256(raw_key, expected_payload.as_bytes());
    let expected_b64 = base64::engine::general_purpose::STANDARD.encode(expected_mac);
    let expected_header = format!(
        "type=master&ver=1.0&sig={}",
        percent_encode_query_component(&expected_b64)
    );
    assert_eq!(header, expected_header);
    assert!(header.starts_with("type=master&ver=1.0&sig="));

    // Invalid base64 key must be rejected cleanly.
    let bad = build_cosmos_master_key_auth(
        "GET",
        "dbs",
        "",
        date,
        &SecretString::new("!!!not-base64!!!"),
    );
    assert!(matches!(bad, Err(CairnError::InvalidInput(_))));

    // Entra ID AAD header format.
    let aad =
        build_cosmos_aad_auth(&SecretString::new("eyJhbGciOiJSUzI1NiJ9.payload.sig+1/2=")).unwrap();
    assert_eq!(
        aad,
        "type=aad&ver=1.0&sig=eyJhbGciOiJSUzI1NiJ9.payload.sig%2B1%2F2%3D"
    );
}

#[test]
fn cosmos_query_payload_builder_supports_filters_and_direct_sql() {
    let spec_filter = DocumentQuerySpec {
        database: "appdb".to_string(),
        collection: "orders".to_string(),
        filter_json: json!({
            "status": "shipped",
            "total": { "$gte": 100 },
            "tags": { "$contains": "vip" },
            "customer.tier": { "$in": ["gold", "platinum"] }
        })
        .to_string(),
        projection_json: Some(json!({ "id": 1, "total": 1 }).to_string()),
        sort_json: Some(json!({ "createdAt": -1 }).to_string()),
        limit: Some(25),
        max_time_ms: None,
    };
    let payload = build_cosmos_query_payload(&spec_filter).unwrap();
    let sql = payload["query"].as_str().unwrap();
    assert!(sql.starts_with("SELECT TOP 25 "));
    assert!(sql.contains("c[\"status\"] = @p"));
    assert!(sql.contains("c[\"total\"] >= @p"));
    assert!(sql.contains("CONTAINS(c[\"tags\"], @p"));
    assert!(sql.contains("c[\"customer\"][\"tier\"] IN ("));
    assert!(sql.contains("ORDER BY c[\"createdAt\"] DESC"));
    let params = payload["parameters"].as_array().unwrap();
    assert_eq!(params.len(), 5);

    // Direct Cosmos SQL JSON envelope
    let spec_sql_obj = DocumentQuerySpec {
        database: "appdb".to_string(),
        collection: "orders".to_string(),
        filter_json: json!({
            "query": "SELECT c.id FROM c WHERE c.active = @active",
            "parameters": [{ "name": "@active", "value": true }]
        })
        .to_string(),
        projection_json: None,
        sort_json: None,
        limit: None,
        max_time_ms: None,
    };
    let payload2 = build_cosmos_query_payload(&spec_sql_obj).unwrap();
    assert_eq!(
        payload2["query"],
        "SELECT c.id FROM c WHERE c.active = @active"
    );
    assert_eq!(payload2["parameters"][0]["name"], "@active");

    // Partition key extraction for nested path
    let doc: serde_json::Map<String, Value> =
        serde_json::from_value(json!({ "id": "o1", "tenant": { "id": "t-42" } })).unwrap();
    let pk = extract_cosmos_partition_key_header(&doc, &["/tenant/id".to_string()]).unwrap();
    assert_eq!(pk, "[\"t-42\"]");
}

#[tokio::test]
async fn cosmos_resolve_auth_supports_master_key_password_fallback_and_entra() {
    let creds = MemoryCredentialProvider::new();
    let pid = Uuid::new_v4();

    let mut cfg = ConnectionConfig {
        profile_id: pid,
        name: "cosmos-test".to_string(),
        engine: EngineId::CosmosDb,
        environment: EnvironmentTag::Development,
        read_only: false,
        host: Some("https://acct.documents.azure.com:443".to_string()),
        port: Some(443),
        database: Some("appdb".to_string()),
        username: None,
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    };

    // Fallback to DatabasePassword when CosmosMasterKey is absent
    creds
        .store_secret(
            pid,
            CredentialKind::DatabasePassword,
            SecretString::new("cGFzcw=="),
        )
        .await
        .unwrap();
    let auth_fb = resolve_cosmos_auth(&cfg, &creds).await.unwrap();
    assert!(matches!(auth_fb, CosmosDbAuth::MasterKey(_)));

    // Prefer CosmosMasterKey over DatabasePassword
    creds
        .store_secret(
            pid,
            CredentialKind::CosmosMasterKey,
            SecretString::new("a2V5"),
        )
        .await
        .unwrap();
    let auth_mk = resolve_cosmos_auth(&cfg, &creds).await.unwrap();
    assert!(matches!(auth_mk, CosmosDbAuth::MasterKey(_)));

    // Entra Client Credentials
    cfg.cloud_auth = Some(CloudAuthConfig {
        provider: Some(CloudProvider::Azure),
        auth_mode: CloudAuthMode::AzureEntraClientSecret,
        azure_tenant_id: Some("tenant-1".to_string()),
        azure_client_id: Some("client-1".to_string()),
        ..CloudAuthConfig::default()
    });
    creds
        .store_secret(
            pid,
            CredentialKind::AzureClientSecret,
            SecretString::new("super-secret"),
        )
        .await
        .unwrap();
    let auth_entra = resolve_cosmos_auth(&cfg, &creds).await.unwrap();
    assert!(matches!(
        auth_entra,
        CosmosDbAuth::EntraClientCredentials { .. }
    ));
}

// ===========================================================================
// Azure Cosmos DB Mock HTTP E2E Tests
// ===========================================================================

#[tokio::test]
async fn cosmos_driver_e2e_hmac_auth_collections_paginated_query_mutations_and_security() {
    let dir = tempdir().unwrap();
    let raw_key = b"cosmos-e2e-hmac-key-0123456789ab";
    let key_b64 = base64::engine::general_purpose::STANDARD.encode(raw_key);
    let key_b64_srv = key_b64.clone();

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let expected_key = SecretString::new(key_b64_srv.clone());
        Box::pin(async move {
            // Verify standard Cosmos DB REST headers on every request.
            assert_eq!(
                req.headers.get("x-ms-version").map(String::as_str),
                Some(COSMOS_API_VERSION)
            );
            let date_hdr = req
                .headers
                .get("x-ms-date")
                .expect("missing x-ms-date header");
            let auth_hdr = req
                .headers
                .get("authorization")
                .expect("missing authorization header");

            // Derive resourceType and resourceLink from path to cryptographically verify HMAC!
            let (res_type, res_link) = match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/dbs") => ("dbs", ""),
                ("GET", "/dbs/appdb/colls") => ("colls", "dbs/appdb"),
                ("GET", "/dbs/appdb/colls/orders") => ("colls", "dbs/appdb/colls/orders"),
                ("POST", "/dbs/appdb/colls/orders/docs") => ("docs", "dbs/appdb/colls/orders"),
                ("DELETE", p) if p.starts_with("/dbs/appdb/colls/orders/docs/") => {
                    ("docs", p.trim_start_matches('/'))
                }
                other => panic!("unexpected Cosmos request: {other:?}"),
            };
            let expected_auth = build_cosmos_master_key_auth(
                &req.method,
                res_type,
                res_link,
                date_hdr,
                &expected_key,
            )
            .unwrap();
            assert_eq!(auth_hdr, &expected_auth, "HMAC signature mismatch!");

            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/dbs") => MockHttpResponse::json_with_headers(
                    200,
                    json!({
                        "Databases": [{ "id": "appdb" }, { "id": "analytics" }]
                    }),
                    vec![(
                        "x-ms-serviceversion".to_string(),
                        "version=2.14.0.0".to_string(),
                    )],
                ),
                ("GET", "/dbs/appdb/colls") => MockHttpResponse::json(
                    200,
                    json!({
                        "DocumentCollections": [
                            {
                                "id": "orders",
                                "partitionKey": { "paths": ["/tenantId"], "kind": "Hash" }
                            },
                            {
                                "id": "users",
                                "partitionKey": { "paths": ["/id"], "kind": "Hash" }
                            }
                        ]
                    }),
                ),
                ("POST", "/dbs/appdb/colls/orders/docs") => {
                    if req
                        .headers
                        .get("x-ms-documentdb-isquery")
                        .map(String::as_str)
                        == Some("true")
                    {
                        assert_eq!(
                            req.headers.get("content-type").map(String::as_str),
                            Some("application/query+json")
                        );
                        assert_eq!(
                            req.headers
                                .get("x-ms-documentdb-query-enablecrosspartition")
                                .map(String::as_str),
                            Some("true")
                        );
                        let cont = req.headers.get("x-ms-continuation").map(String::as_str);
                        if cont.is_none() {
                            MockHttpResponse::json_with_headers(
                                200,
                                json!({
                                    "Documents": [
                                        { "id": "ord-1", "tenantId": "t1", "amount": 50 },
                                        { "id": "ord-2", "tenantId": "t1", "amount": 75 }
                                    ]
                                }),
                                vec![("x-ms-continuation".to_string(), "tok-page-2".to_string())],
                            )
                        } else {
                            assert_eq!(cont, Some("tok-page-2"));
                            MockHttpResponse::json(
                                200,
                                json!({
                                    "Documents": [
                                        { "id": "ord-3", "tenantId": "t2", "amount": 120 }
                                    ]
                                }),
                            )
                        }
                    } else {
                        // Insert or Upsert mutation
                        let pk = req
                            .headers
                            .get("x-ms-documentdb-partitionkey")
                            .expect("missing partition key header");
                        assert!(pk.starts_with('[') && pk.ends_with(']'));
                        let body_json: Value = serde_json::from_slice(&req.body).unwrap();
                        let status = if req
                            .headers
                            .get("x-ms-documentdb-is-upsert")
                            .map(String::as_str)
                            == Some("true")
                        {
                            200
                        } else {
                            201
                        };
                        MockHttpResponse::json(status, body_json)
                    }
                }
                ("DELETE", "/dbs/appdb/colls/orders/docs/ord-1") => {
                    assert_eq!(
                        req.headers
                            .get("x-ms-documentdb-partitionkey")
                            .map(String::as_str),
                        Some("[\"t1\"]")
                    );
                    MockHttpResponse::empty(204)
                }
                ("DELETE", "/dbs/appdb/colls/orders/docs/missing") => MockHttpResponse::json(
                    404,
                    json!({ "code": "NotFound", "message": "Entity with the specified id does not exist" }),
                ),
                other => MockHttpResponse::json(
                    404,
                    json!({ "code": "NotFound", "message": format!("unhandled {other:?}") }),
                ),
            }
        })
    });

    let (port, recorded) = spawn_mock_http_server(handler).await;
    let opts = CosmosDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        default_database: Some("appdb".to_string()),
        auth: CosmosDbAuth::MasterKey(SecretString::new(key_b64.clone())),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true, // Loopback emulator MUST be allowed even in Air-Gap mode!
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };

    // Verify Debug output redacts the master key.
    let dbg_str = format!("{opts:?}");
    assert!(!dbg_str.contains(&key_b64));
    assert!(dbg_str.contains("[REDACTED]"));

    let driver = CosmosDbDriver::connect(opts).await.unwrap();
    assert_eq!(driver.engine_id(), EngineId::CosmosDb);
    assert_eq!(driver.supported_paradigms(), &[Paradigm::Document]);

    let ctx = make_ctx(false, EnvironmentTag::Development);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health
        .server_version
        .as_deref()
        .unwrap()
        .contains("2.14.0.0"));

    // list_databases & list_collections (also caches `/tenantId` partition key path)
    let dbs = driver.list_databases(&ctx).await.unwrap();
    assert_eq!(dbs, vec!["analytics".to_string(), "appdb".to_string()]);
    let colls = driver.list_collections(&ctx).await.unwrap();
    assert_eq!(colls.len(), 2);
    assert_eq!(colls[0].name, "orders");
    assert_eq!(colls[1].name, "users");

    // Paginated find_stream across 2 pages via x-ms-continuation
    let outcome = driver
        .find_stream(
            &ctx,
            DocumentQuerySpec {
                database: "appdb".to_string(),
                collection: "orders".to_string(),
                filter_json: json!({ "amount": { "$gte": 50 } }).to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(outcome.handle.total_items, 3);
    let page = outcome.handle.read_slice(0, 10).unwrap();
    let ids: Vec<String> = page
        .iter()
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(ids, vec!["ord-1", "ord-2", "ord-3"]);

    // Insert, Replace (Upsert), Delete, and apply_document_mutations
    let inserted_id = driver
        .insert_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-9", "tenantId": "t9", "amount": 99 }).to_string(),
        )
        .await
        .unwrap();
    assert_eq!(inserted_id, "ord-9");

    let replaced = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-9", "tenantId": "t9" }).to_string(),
            &json!({ "id": "ord-9", "tenantId": "t9", "amount": 199 }).to_string(),
        )
        .await
        .unwrap();
    assert_eq!(replaced, 1);

    // Confirm upsert header was sent
    let saw_upsert = recorded.lock().unwrap().iter().any(|r| {
        r.headers
            .get("x-ms-documentdb-is-upsert")
            .map(String::as_str)
            == Some("true")
    });
    assert!(saw_upsert);

    assert_eq!(
        driver
            .delete_document(
                &ctx,
                "appdb",
                "orders",
                &json!({ "id": "ord-1", "tenantId": "t1" }).to_string(),
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        driver
            .delete_document(
                &ctx,
                "appdb",
                "orders",
                &json!({ "id": "missing", "tenantId": "t1" }).to_string(),
            )
            .await
            .unwrap(),
        0
    );

    let summary = driver
        .apply_document_mutations(
            &ctx,
            "appdb",
            "orders",
            &[
                CosmosDocumentMutation::Insert {
                    document_json: json!({ "id": "ord-10", "tenantId": "t1" }).to_string(),
                    partition_key_json: None,
                },
                CosmosDocumentMutation::Upsert {
                    document_json: json!({ "id": "ord-10", "tenantId": "t1", "v": 2 }).to_string(),
                    partition_key_json: None,
                },
                CosmosDocumentMutation::Delete {
                    id: "ord-1".to_string(),
                    partition_key_json: Some("[\"t1\"]".to_string()),
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(summary.inserted, 1);
    assert_eq!(summary.upserted, 1);
    assert_eq!(summary.deleted, 1);

    // PreExecutionPolicy: Production write without confirmed_dangerous requires confirmation!
    let prod_ctx = make_ctx(false, EnvironmentTag::Production);
    let prod_err = driver
        .insert_document(
            &prod_ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-p", "tenantId": "t1" }).to_string(),
        )
        .await
        .unwrap_err();
    assert!(matches!(prod_err, CairnError::ConfirmationRequired(_)));

    // Read-only context blocks all mutations without hitting the network!
    let ro_ctx = make_ctx(true, EnvironmentTag::Development);
    let req_count_before = recorded.lock().unwrap().len();
    assert!(matches!(
        driver
            .insert_document(&ro_ctx, "appdb", "orders", "{\"id\":\"x\"}")
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .replace_document(
                &ro_ctx,
                "appdb",
                "orders",
                "{\"id\":\"x\"}",
                "{\"id\":\"x\"}"
            )
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .delete_document(&ro_ctx, "appdb", "orders", "{\"id\":\"x\"}")
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .apply_document_mutations(
                &ro_ctx,
                "appdb",
                "orders",
                &[CosmosDocumentMutation::Delete {
                    id: "x".to_string(),
                    partition_key_json: None
                }]
            )
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert_eq!(recorded.lock().unwrap().len(), req_count_before);

    // CancellationToken respected before request
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancel_ctx = make_ctx(false, EnvironmentTag::Development).with_cancellation_token(cancel);
    assert!(matches!(
        driver
            .find_stream(
                &cancel_ctx,
                DocumentQuerySpec {
                    database: "appdb".to_string(),
                    collection: "orders".to_string(),
                    filter_json: "{}".to_string(),
                    projection_json: None,
                    sort_json: None,
                    limit: None,
                    max_time_ms: None,
                },
            )
            .await,
        Err(CairnError::Cancelled)
    ));

    let metrics = driver.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::CosmosDb);
    driver.disconnect().await.unwrap();
}

#[tokio::test]
async fn cosmos_driver_entra_id_oauth_flow_caches_token_and_sends_type_aad() {
    let dir = tempdir().unwrap();
    let token_hits = Arc::new(AtomicUsize::new(0));
    let token_hits_srv = Arc::clone(&token_hits);

    // Mock Entra ID OAuth2 token server
    let entra_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let hits = Arc::clone(&token_hits_srv);
        Box::pin(async move {
            hits.fetch_add(1, Ordering::SeqCst);
            assert_eq!(req.method, "POST");
            assert_eq!(req.path_and_query, "/tenant-abc/oauth2/v2.0/token");
            let form = String::from_utf8_lossy(&req.body);
            assert!(form.contains("grant_type=client_credentials"));
            assert!(form.contains("https%3A%2F%2Fcosmos.azure.com%2F.default"));
            MockHttpResponse::json(
                200,
                json!({
                    "access_token": "entra-cosmos-jwt-token-xyz",
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }),
            )
        })
    });
    let (entra_port, _) = spawn_mock_http_server(entra_handler).await;

    // Mock Cosmos DB server verifying `Authorization: type=aad&ver=1.0&sig=...`
    let cosmos_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        Box::pin(async move {
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("type=aad&ver=1.0&sig=entra-cosmos-jwt-token-xyz")
            );
            MockHttpResponse::json(200, json!({ "Databases": [{ "id": "aad_db" }] }))
        })
    });
    let (cosmos_port, _) = spawn_mock_http_server(cosmos_handler).await;

    let opts = CosmosDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{cosmos_port}"),
        default_database: Some("aad_db".to_string()),
        auth: CosmosDbAuth::EntraClientCredentials {
            tenant_id: "tenant-abc".to_string(),
            client_id: "client-123".to_string(),
            client_secret: SecretString::new("entra-secret-value"),
            scope: None,
            authority_url_override: Some(format!("http://127.0.0.1:{entra_port}")),
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: true,
        air_gapped: false,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };

    let driver = CosmosDbDriver::connect(opts).await.unwrap();
    let ctx = make_ctx(false, EnvironmentTag::Development);
    let dbs = driver.list_databases(&ctx).await.unwrap();
    assert_eq!(dbs, vec!["aad_db".to_string()]);
    // Token was acquired once during connect and reused from CloudTokenCache on list_databases!
    assert_eq!(token_hits.load(Ordering::SeqCst), 1);

    // Driver-level read_only blocks insert even if ExecutionContext.read_only == false
    assert!(matches!(
        driver
            .insert_document(&ctx, "aad_db", "c1", "{\"id\":\"1\"}")
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
}

#[tokio::test]
async fn cosmos_driver_rejects_external_host_in_air_gap_and_plaintext_non_loopback() {
    let air_gap_opts = CosmosDbConnectOptions {
        endpoint_url: "https://my-account.documents.azure.com:443".to_string(),
        default_database: None,
        auth: CosmosDbAuth::MasterKey(SecretString::new("a2V5")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: None,
        io_timeout_ms: None,
        spill_dir: None,
    };
    let err = CosmosDbDriver::connect(air_gap_opts).await.err().unwrap();
    assert!(matches!(err, CairnError::PolicyDenied(_)));

    let plaintext_opts = CosmosDbConnectOptions {
        endpoint_url: "http://my-account.documents.azure.com:80".to_string(),
        default_database: None,
        auth: CosmosDbAuth::MasterKey(SecretString::new("a2V5")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: false,
        connect_timeout_ms: None,
        io_timeout_ms: None,
        spill_dir: None,
    };
    let tls_err = CosmosDbDriver::connect(plaintext_opts).await.err().unwrap();
    assert!(matches!(tls_err, CairnError::Tls(_)));
}

// ===========================================================================
// Google Cloud Firestore Unit Tests
// ===========================================================================

#[test]
fn firestore_value_ext_json_round_trip_is_lossless_for_all_types() {
    let firestore_values = vec![
        ("null", json!({ "nullValue": null }), json!(null)),
        ("bool_t", json!({ "booleanValue": true }), json!(true)),
        ("bool_f", json!({ "booleanValue": false }), json!(false)),
        ("small_int", json!({ "integerValue": "42" }), json!(42)),
        (
            "big_int_pos",
            json!({ "integerValue": "9223372036854775807" }),
            json!({ "$numberLong": "9223372036854775807" }),
        ),
        (
            "big_int_neg",
            json!({ "integerValue": "-9223372036854775808" }),
            json!({ "$numberLong": "-9223372036854775808" }),
        ),
        ("double", json!({ "doubleValue": 3.25 }), json!(3.25)),
        (
            "double_nan",
            json!({ "doubleValue": "NaN" }),
            json!({ "$numberDouble": "NaN" }),
        ),
        (
            "string",
            json!({ "stringValue": "hello firestore" }),
            json!("hello firestore"),
        ),
        (
            "timestamp",
            json!({ "timestampValue": "2026-06-15T08:30:00.123Z" }),
            json!({ "$date": "2026-06-15T08:30:00.123Z" }),
        ),
        (
            "bytes",
            json!({ "bytesValue": "aGVsbG8=" }),
            json!({ "$binary": { "base64": "aGVsbG8=", "subType": "00" } }),
        ),
        (
            "geopoint",
            json!({ "geoPointValue": { "latitude": 35.6762, "longitude": 139.6503 } }),
            json!({ "$geoPoint": { "latitude": 35.6762, "longitude": 139.6503 } }),
        ),
        (
            "reference",
            json!({ "referenceValue": "projects/p1/databases/(default)/documents/users/u1" }),
            json!({ "$ref": "projects/p1/databases/(default)/documents/users/u1" }),
        ),
        (
            "array",
            json!({
                "arrayValue": {
                    "values": [
                        { "stringValue": "a" },
                        { "integerValue": "9007199254740993" }
                    ]
                }
            }),
            json!(["a", { "$numberLong": "9007199254740993" }]),
        ),
        ("empty_array", json!({ "arrayValue": {} }), json!([])),
        (
            "map",
            json!({
                "mapValue": {
                    "fields": {
                        "nested": { "booleanValue": true },
                        "ts": { "timestampValue": "2026-01-01T00:00:00Z" }
                    }
                }
            }),
            json!({
                "nested": true,
                "ts": { "$date": "2026-01-01T00:00:00Z" }
            }),
        ),
        ("empty_map", json!({ "mapValue": {} }), json!({})),
    ];

    for (name, fs_val, expected_ext) in firestore_values {
        let decoded = firestore_value_to_ext_json(&fs_val)
            .unwrap_or_else(|e| panic!("decode failed for {name}: {e}"));
        assert_eq!(decoded, expected_ext, "decode mismatch for {name}");
        let re_encoded = ext_json_to_firestore_value(&decoded)
            .unwrap_or_else(|e| panic!("encode failed for {name}: {e}"));
        assert_eq!(re_encoded, fs_val, "round-trip mismatch for {name}");
    }

    // Full document decode & re-encode strips metadata keys cleanly
    let raw_doc = json!({
        "name": "projects/demo/databases/(default)/documents/users/u-1",
        "fields": {
            "name": { "stringValue": "Ada" },
            "bigId": { "integerValue": "9223372036854775800" }
        },
        "createTime": "2026-01-01T00:00:00Z"
    });
    let ext_doc = firestore_document_to_ext_json(&raw_doc).unwrap();
    assert_eq!(ext_doc["_id"], "u-1");
    assert_eq!(ext_doc["name"], "Ada");
    assert_eq!(ext_doc["bigId"]["$numberLong"], "9223372036854775800");

    let (opt_id, fields) = ext_json_to_firestore_fields(ext_doc.as_object().unwrap()).unwrap();
    assert_eq!(opt_id.as_deref(), Some("u-1"));
    assert!(!fields.contains_key("_id"));
    assert!(!fields.contains_key("_name"));
    assert_eq!(fields["bigId"]["integerValue"], "9223372036854775800");
}

#[test]
fn firestore_structured_query_builder_handles_filters_sort_select_limit() {
    let spec = DocumentQuerySpec {
        database: DEFAULT_FIRESTORE_DATABASE.to_string(),
        collection: "users".to_string(),
        filter_json: json!({
            "role": "admin",
            "score": { "$gt": 10 },
            "deletedAt": null
        })
        .to_string(),
        projection_json: Some(json!({ "role": 1, "score": 1 }).to_string()),
        sort_json: Some(json!({ "score": -1 }).to_string()),
        limit: Some(50),
        max_time_ms: None,
    };

    let body = build_firestore_structured_query(&spec).unwrap();
    let sq = &body["structuredQuery"];
    assert_eq!(sq["from"][0]["collectionId"], "users");
    assert_eq!(sq["limit"], 50);
    assert_eq!(sq["orderBy"][0]["field"]["fieldPath"], "score");
    assert_eq!(sq["orderBy"][0]["direction"], "DESCENDING");
    assert_eq!(sq["where"]["compositeFilter"]["op"], "AND");
    assert_eq!(
        sq["where"]["compositeFilter"]["filters"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn firestore_resolve_auth_handles_bearer_and_emulator_loopback() {
    let creds = MemoryCredentialProvider::new();
    let pid = Uuid::new_v4();
    let cfg = ConnectionConfig {
        profile_id: pid,
        name: "fs-emu".to_string(),
        engine: EngineId::Firestore,
        environment: EnvironmentTag::Development,
        read_only: false,
        host: Some("http://127.0.0.1:8080".to_string()),
        port: Some(8080),
        database: Some("(default)".to_string()),
        username: None,
        file_path: None,
        tls_enabled: false,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    };
    let auth_emu = resolve_firestore_auth(&cfg, &creds).await.unwrap();
    assert!(matches!(auth_emu, FirestoreAuth::Emulator));

    creds
        .store_secret(pid, CredentialKind::ApiToken, SecretString::new("ya29.tok"))
        .await
        .unwrap();
    let auth_tok = resolve_firestore_auth(&cfg, &creds).await.unwrap();
    assert!(matches!(auth_tok, FirestoreAuth::BearerToken(_)));
}

// ===========================================================================
// Google Cloud Firestore Mock HTTP E2E Tests
// ===========================================================================

#[tokio::test]
async fn firestore_emulator_e2e_air_gap_allowed_collections_run_query_fallback_crud_and_ro() {
    let dir = tempdir().unwrap();

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        Box::pin(async move {
            // Emulator mode sends NO Authorization header!
            assert!(!req.headers.contains_key("authorization"));

            match (req.method.as_str(), req.path_and_query.as_str()) {
                (
                    "POST",
                    "/v1/projects/demo-proj/databases/%28default%29/documents:listCollectionIds",
                ) => {
                    let body: Value =
                        serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
                    if body.get("pageSize").and_then(Value::as_u64) == Some(1) {
                        return MockHttpResponse::json(200, json!({ "collectionIds": ["users"] }));
                    }
                    if body.get("pageToken").is_none() {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "collectionIds": ["orders", "users"],
                                "nextPageToken": "coll-page-2"
                            }),
                        )
                    } else {
                        assert_eq!(body["pageToken"], "coll-page-2");
                        MockHttpResponse::json(200, json!({ "collectionIds": ["audit_logs"] }))
                    }
                }
                ("POST", "/v1/projects/demo-proj/databases/%28default%29/documents:runQuery") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    let coll_id = body["structuredQuery"]["from"][0]["collectionId"]
                        .as_str()
                        .unwrap_or("");
                    if coll_id == "fallback_items" {
                        // Trigger fallback to GET .../documents/fallback_items pagination!
                        return MockHttpResponse::json(
                            404,
                            json!({ "error": { "code": 404, "status": "NOT_FOUND", "message": "runQuery unsupported" } }),
                        );
                    }
                    MockHttpResponse::json(
                        200,
                        json!([
                            {
                                "document": {
                                    "name": "projects/demo-proj/databases/(default)/documents/users/u1",
                                    "fields": {
                                        "name": { "stringValue": "Alice" },
                                        "snowflakeId": { "integerValue": "9223372036854775807" },
                                        "createdAt": { "timestampValue": "2026-03-01T10:00:00Z" },
                                        "location": { "geoPointValue": { "latitude": 35.68, "longitude": 139.76 } }
                                    }
                                },
                                "readTime": "2026-03-01T10:00:01Z"
                            },
                            {
                                "readTime": "2026-03-01T10:00:01Z"
                            }
                        ]),
                    )
                }
                ("GET", p)
                    if p.starts_with(
                        "/v1/projects/demo-proj/databases/%28default%29/documents/fallback_items",
                    ) =>
                {
                    if !p.contains("pageToken=") {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "documents": [
                                    {
                                        "name": "projects/demo-proj/databases/(default)/documents/fallback_items/f1",
                                        "fields": { "k": { "stringValue": "v1" } }
                                    }
                                ],
                                "nextPageToken": "fb-tok-2"
                            }),
                        )
                    } else {
                        assert!(p.contains("pageToken=fb-tok-2"));
                        MockHttpResponse::json(
                            200,
                            json!({
                                "documents": [
                                    {
                                        "name": "projects/demo-proj/databases/(default)/documents/fallback_items/f2",
                                        "fields": { "k": { "stringValue": "v2" } }
                                    }
                                ]
                            }),
                        )
                    }
                }
                ("POST", p)
                    if p.starts_with(
                        "/v1/projects/demo-proj/databases/%28default%29/documents/users",
                    ) =>
                {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    assert!(body.get("fields").is_some());
                    let id = p.split("documentId=").nth(1).unwrap_or("auto-generated-id");
                    MockHttpResponse::json(
                        200,
                        json!({
                            "name": format!("projects/demo-proj/databases/(default)/documents/users/{id}"),
                            "fields": body["fields"]
                        }),
                    )
                }
                ("PATCH", "/v1/projects/demo-proj/databases/%28default%29/documents/users/u1") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    assert_eq!(body["fields"]["name"]["stringValue"], "Alice Updated");
                    MockHttpResponse::json(
                        200,
                        json!({
                            "name": "projects/demo-proj/databases/(default)/documents/users/u1",
                            "fields": body["fields"]
                        }),
                    )
                }
                ("DELETE", "/v1/projects/demo-proj/databases/%28default%29/documents/users/u1") => {
                    MockHttpResponse::json(200, json!({}))
                }
                (
                    "DELETE",
                    "/v1/projects/demo-proj/databases/%28default%29/documents/users/missing",
                ) => MockHttpResponse::json(
                    404,
                    json!({ "error": { "code": 404, "status": "NOT_FOUND", "message": "missing" } }),
                ),
                other => MockHttpResponse::json(
                    404,
                    json!({ "error": { "code": 404, "status": "NOT_FOUND", "message": format!("unhandled {other:?}") } }),
                ),
            }
        })
    });

    let (port, recorded) = spawn_mock_http_server(handler).await;
    let opts = FirestoreConnectOptions {
        project_id: "demo-proj".to_string(),
        database_id: DEFAULT_FIRESTORE_DATABASE.to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        auth: FirestoreAuth::Emulator,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true, // Local loopback emulator MUST work in Air-Gap mode!
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };

    let driver = FirestoreDriver::connect(opts).await.unwrap();
    assert_eq!(driver.engine_id(), EngineId::Firestore);
    assert_eq!(driver.supported_paradigms(), &[Paradigm::Document]);

    let ctx = make_ctx(false, EnvironmentTag::Development);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.detail.as_deref().unwrap().contains("emulator"));

    // Paginated :listCollectionIds across 2 pages
    let colls = driver.list_collections(&ctx).await.unwrap();
    let names: Vec<&str> = colls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["audit_logs", "orders", "users"]);

    // :runQuery streaming into NdjsonPageHandle with Extended JSON fidelity
    let run_res = driver
        .find_stream(
            &ctx,
            DocumentQuerySpec {
                database: "(default)".to_string(),
                collection: "users".to_string(),
                filter_json: json!({ "name": "Alice" }).to_string(),
                projection_json: None,
                sort_json: None,
                limit: Some(10),
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(run_res.handle.total_items, 1);
    let doc: Value = serde_json::from_str(&run_res.handle.read_slice(0, 1).unwrap()[0]).unwrap();
    assert_eq!(doc["_id"], "u1");
    assert_eq!(doc["name"], "Alice");
    assert_eq!(doc["snowflakeId"]["$numberLong"], "9223372036854775807");
    assert_eq!(doc["createdAt"]["$date"], "2026-03-01T10:00:00Z");
    assert_eq!(doc["location"]["$geoPoint"]["latitude"], 35.68);

    // Fallback GET .../documents/fallback_items pagination across 2 pages
    let fb_res = driver
        .find_stream(
            &ctx,
            DocumentQuerySpec {
                database: "(default)".to_string(),
                collection: "fallback_items".to_string(),
                filter_json: "{}".to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(fb_res.handle.total_items, 2);

    // CRUD: Create, Patch, Delete, apply_document_mutations
    let created_id = driver
        .insert_document(
            &ctx,
            "(default)",
            "users",
            &json!({ "_id": "u2", "name": "Bob", "age": 31 }).to_string(),
        )
        .await
        .unwrap();
    assert_eq!(created_id, "u2");

    assert_eq!(
        driver
            .replace_document(
                &ctx,
                "(default)",
                "users",
                &json!({ "_id": "u1" }).to_string(),
                &json!({ "name": "Alice Updated" }).to_string(),
            )
            .await
            .unwrap(),
        1
    );

    assert_eq!(
        driver
            .delete_document(
                &ctx,
                "(default)",
                "users",
                &json!({ "_id": "u1" }).to_string()
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        driver
            .delete_document(
                &ctx,
                "(default)",
                "users",
                &json!({ "_id": "missing" }).to_string(),
            )
            .await
            .unwrap(),
        0
    );

    let summary = driver
        .apply_document_mutations(
            &ctx,
            "(default)",
            "users",
            &[
                FirestoreDocumentMutation::Create {
                    document_id: Some("u3".to_string()),
                    document_json: json!({ "name": "Charlie" }).to_string(),
                },
                FirestoreDocumentMutation::Patch {
                    document_id: "u1".to_string(),
                    document_json: json!({ "name": "Alice Updated" }).to_string(),
                },
                FirestoreDocumentMutation::Delete {
                    document_id: "u1".to_string(),
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(summary.created, 1);
    assert_eq!(summary.patched, 1);
    assert_eq!(summary.deleted, 1);

    // Read-only enforcement without issuing HTTP requests
    let ro_ctx = make_ctx(true, EnvironmentTag::Development);
    let count_before = recorded.lock().unwrap().len();
    assert!(matches!(
        driver
            .insert_document(&ro_ctx, "(default)", "users", "{\"name\":\"nope\"}")
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .replace_document(
                &ro_ctx,
                "(default)",
                "users",
                "{\"_id\":\"u1\"}",
                "{\"name\":\"x\"}"
            )
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .delete_document(&ro_ctx, "(default)", "users", "{\"_id\":\"u1\"}")
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert!(matches!(
        driver
            .apply_document_mutations(
                &ro_ctx,
                "(default)",
                "users",
                &[FirestoreDocumentMutation::Delete {
                    document_id: "u1".to_string()
                }]
            )
            .await,
        Err(CairnError::ReadOnlyViolation(_))
    ));
    assert_eq!(recorded.lock().unwrap().len(), count_before);

    // Production PreExecutionPolicy requires explicit confirmation
    let prod_ctx = make_ctx(false, EnvironmentTag::Production);
    assert!(matches!(
        driver
            .delete_document(
                &prod_ctx,
                "(default)",
                "users",
                &json!({ "_id": "u1" }).to_string(),
            )
            .await,
        Err(CairnError::ConfirmationRequired(_))
    ));

    let metrics = driver.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::Firestore);
    driver.disconnect().await.unwrap();
}

#[tokio::test]
async fn firestore_gcp_adc_oauth_exchange_caches_token_and_redacts_errors() {
    let dir = tempdir().unwrap();
    let oauth_hits = Arc::new(AtomicUsize::new(0));
    let oauth_hits_srv = Arc::clone(&oauth_hits);

    let oauth_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let hits = Arc::clone(&oauth_hits_srv);
        Box::pin(async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let form = String::from_utf8_lossy(&req.body);
            assert!(form.contains("grant_type=refresh_token"));
            assert!(form.contains("refresh_token=gcp-adc-refresh-secret"));
            MockHttpResponse::json(
                200,
                json!({
                    "access_token": "ya29.firestore-adc-access-token",
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }),
            )
        })
    });
    let (oauth_port, _) = spawn_mock_http_server(oauth_handler).await;

    let fs_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        Box::pin(async move {
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("Bearer ya29.firestore-adc-access-token")
            );
            if req.path_and_query.ends_with(":runQuery") {
                // Echo a fake Bearer token inside the server error to prove Redactor scrubs it!
                return MockHttpResponse::json(
                    403,
                    json!({
                        "error": {
                            "code": 403,
                            "status": "PERMISSION_DENIED",
                            "message": "denied for Authorization: Bearer ya29.super-secret-leaked-token"
                        }
                    }),
                );
            }
            MockHttpResponse::json(200, json!({ "collectionIds": ["profiles"] }))
        })
    });
    let (fs_port, _) = spawn_mock_http_server(fs_handler).await;

    let opts = FirestoreConnectOptions {
        project_id: "prod-gcp".to_string(),
        database_id: "(default)".to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{fs_port}")),
        auth: FirestoreAuth::GcpAdc {
            credentials: GcpAdcCredentials::AuthorizedUser {
                client_id: "gcp-client-id".to_string(),
                client_secret: SecretString::new("gcp-client-secret"),
                refresh_token: SecretString::new("gcp-adc-refresh-secret"),
                quota_project_id: Some("prod-gcp".to_string()),
                token_uri: format!("http://127.0.0.1:{oauth_port}/token"),
            },
            token_uri_override: None,
            scopes: vec![GCP_DATASTORE_SCOPE.to_string()],
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: false,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    };

    let dbg_str = format!("{opts:?}");
    assert!(!dbg_str.contains("gcp-adc-refresh-secret"));
    assert!(!dbg_str.contains("gcp-client-secret"));

    let driver = FirestoreDriver::connect(opts).await.unwrap();
    let ctx = make_ctx(false, EnvironmentTag::Development);
    let colls = driver.list_collections(&ctx).await.unwrap();
    assert_eq!(colls.len(), 1);
    assert_eq!(colls[0].name, "profiles");
    // OAuth token fetched once and reused from CloudTokenCache!
    assert_eq!(oauth_hits.load(Ordering::SeqCst), 1);

    // Error redaction check
    let err = driver
        .find_stream(
            &ctx,
            DocumentQuerySpec {
                database: "(default)".to_string(),
                collection: "profiles".to_string(),
                filter_json: json!({ "active": true }).to_string(),
                projection_json: None,
                sort_json: None,
                limit: None,
                max_time_ms: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CairnError::AuthFailed(_)));
    let err_text = err.to_string();
    assert!(!err_text.contains("ya29.super-secret-leaked-token"));
    assert!(err_text.contains("[REDACTED]"));
}

#[tokio::test]
async fn firestore_external_host_blocked_in_air_gap_and_plaintext_non_loopback_blocked() {
    let air_gap_opts = FirestoreConnectOptions {
        project_id: "prod-gcp".to_string(),
        database_id: "(default)".to_string(),
        endpoint_url: None, // defaults to https://firestore.googleapis.com
        auth: FirestoreAuth::BearerToken(SecretString::new("ya29.tok")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: None,
        io_timeout_ms: None,
        spill_dir: None,
    };
    let err = FirestoreDriver::connect(air_gap_opts).await.err().unwrap();
    assert!(matches!(err, CairnError::PolicyDenied(_)));

    let plaintext_opts = FirestoreConnectOptions {
        project_id: "prod-gcp".to_string(),
        database_id: "(default)".to_string(),
        endpoint_url: Some("http://firestore.example.com:8080".to_string()),
        auth: FirestoreAuth::BearerToken(SecretString::new("ya29.tok")),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: false,
        connect_timeout_ms: None,
        io_timeout_ms: None,
        spill_dir: None,
    };
    let tls_err = FirestoreDriver::connect(plaintext_opts)
        .await
        .err()
        .unwrap();
    assert!(matches!(tls_err, CairnError::Tls(_)));
}

#[tokio::test]
async fn cosmosdb_rotates_rolling_refresh_token_and_retries_once_on_401() {
    let dir = tempdir().unwrap();
    let seen_refresh_tokens = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_rt_srv = Arc::clone(&seen_refresh_tokens);
    let token_issue_count = Arc::new(AtomicUsize::new(0));
    let token_issue_srv = Arc::clone(&token_issue_count);

    let entra_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let seen = Arc::clone(&seen_rt_srv);
        let counter = Arc::clone(&token_issue_srv);
        Box::pin(async move {
            let body = String::from_utf8_lossy(&req.body).into_owned();
            seen.lock().unwrap().push(body);
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            MockHttpResponse::json(
                200,
                json!({
                    "access_token": format!("cosmos-entra-token-{n}"),
                    "refresh_token": format!("cosmos-rt-v{}", n + 1),
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }),
            )
        })
    });
    let (entra_port, _) = spawn_mock_http_server(entra_handler).await;

    let cosmos_calls = Arc::new(AtomicUsize::new(0));
    let cosmos_calls_srv = Arc::clone(&cosmos_calls);
    let cosmos_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let calls = Arc::clone(&cosmos_calls_srv);
        Box::pin(async move {
            let call_num = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            if call_num == 1 {
                // Connect probe succeeds with token-1
                assert!(auth.contains("cosmos-entra-token-1"), "got {auth}");
                return MockHttpResponse::json(200, json!({ "Databases": [{ "id": "appdb" }] }));
            }
            if call_num == 2 {
                // Simulate revoked token-1 -> 401 triggers cache invalidation & single retry
                assert!(auth.contains("cosmos-entra-token-1"), "got {auth}");
                return MockHttpResponse::json(401, json!({ "message": "token revoked" }));
            }
            // Retry must present freshly refreshed token-2 (acquired using rotated refresh_token v2!)
            assert!(auth.contains("cosmos-entra-token-2"), "got {auth}");
            MockHttpResponse::json(200, json!({ "Databases": [{ "id": "appdb" }] }))
        })
    });
    let (cosmos_port, _) = spawn_mock_http_server(cosmos_handler).await;

    let driver = CosmosDbDriver::connect(CosmosDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{cosmos_port}"),
        default_database: Some("appdb".to_string()),
        auth: CosmosDbAuth::EntraRefreshToken {
            tenant_id: "tenant-1".to_string(),
            client_id: "client-1".to_string(),
            refresh_token: SecretString::new("cosmos-rt-v1"),
            scope: None,
            authority_url_override: Some(format!("http://127.0.0.1:{entra_port}")),
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: false,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx(false, EnvironmentTag::Development);
    let dbs = driver.list_databases(&ctx).await.unwrap();
    assert_eq!(dbs, vec!["appdb".to_string()]);
    assert_eq!(token_issue_count.load(Ordering::SeqCst), 2);
    let rt_bodies = seen_refresh_tokens.lock().unwrap();
    assert!(rt_bodies[0].contains("refresh_token=cosmos-rt-v1"));
    assert!(rt_bodies[1].contains("refresh_token=cosmos-rt-v2"));
}

#[tokio::test]
async fn firestore_invalidates_token_cache_and_retries_once_on_401() {
    let dir = tempdir().unwrap();
    let oauth_hits = Arc::new(AtomicUsize::new(0));
    let oauth_hits_srv = Arc::clone(&oauth_hits);

    let oauth_handler: MockHttpHandler = Arc::new(move |_req: RecordedHttpRequest| {
        let hits = Arc::clone(&oauth_hits_srv);
        Box::pin(async move {
            let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
            MockHttpResponse::json(
                200,
                json!({
                    "access_token": format!("ya29.fs-token-{n}"),
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }),
            )
        })
    });
    let (oauth_port, _) = spawn_mock_http_server(oauth_handler).await;

    let fs_calls = Arc::new(AtomicUsize::new(0));
    let fs_calls_srv = Arc::clone(&fs_calls);
    let fs_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let calls = Arc::clone(&fs_calls_srv);
        Box::pin(async move {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            if n == 1 {
                assert_eq!(auth, "Bearer ya29.fs-token-1");
                return MockHttpResponse::json(200, json!({ "collectionIds": ["users"] }));
            }
            if n == 2 {
                assert_eq!(auth, "Bearer ya29.fs-token-1");
                return MockHttpResponse::json(401, json!({ "error": { "message": "expired" } }));
            }
            assert_eq!(auth, "Bearer ya29.fs-token-2");
            MockHttpResponse::json(200, json!({ "collectionIds": ["users", "orders"] }))
        })
    });
    let (fs_port, _) = spawn_mock_http_server(fs_handler).await;

    let driver = FirestoreDriver::connect(FirestoreConnectOptions {
        project_id: "retry-proj".to_string(),
        database_id: "(default)".to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{fs_port}")),
        auth: FirestoreAuth::GcpAdc {
            credentials: GcpAdcCredentials::AuthorizedUser {
                client_id: "cid".to_string(),
                client_secret: SecretString::new("csec"),
                refresh_token: SecretString::new("rt"),
                quota_project_id: None,
                token_uri: format!("http://127.0.0.1:{oauth_port}/token"),
            },
            token_uri_override: None,
            scopes: vec![GCP_DATASTORE_SCOPE.to_string()],
        },
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: false,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx(false, EnvironmentTag::Development);
    let colls = driver.list_collections(&ctx).await.unwrap();
    assert_eq!(colls.len(), 2);
    assert_eq!(oauth_hits.load(Ordering::SeqCst), 2);
}
