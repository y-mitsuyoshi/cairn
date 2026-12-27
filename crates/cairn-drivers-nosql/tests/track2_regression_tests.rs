#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use cairn_core::tls::TlsConfig;
use cairn_core::{
    CairnError, DataSourceDriver, DocumentDriver, DocumentQuerySpec, EnvironmentTag,
    ExecutionContext, SecretString,
};
use cairn_drivers_nosql::{
    build_cosmos_query_payload, build_es_paginated_search_plan, build_firestore_structured_query,
    compile_firestore_structured_query, ensure_es_deterministic_sort, ext_json_to_firestore_fields,
    extract_es_exact_total_hits, extract_es_last_hit_sort, firestore_document_to_ext_json,
    CompiledFirestoreQuery, CosmosDbAuth, CosmosDbConnectOptions, CosmosDbDriver,
    CosmosDocumentMutation, CouchDbAuth, CouchDbConnectOptions, CouchDbDriver,
    DynamoDbConnectOptions, DynamoDbDriver, ElasticsearchAuth, ElasticsearchConnectOptions,
    ElasticsearchDriver, FirestoreAuth, FirestoreConnectOptions, FirestoreDocumentMutation,
    FirestoreDriver, DEFAULT_FIRESTORE_DATABASE, FIRESTORE_USER_FIELDS_KEY,
};
use serde_json::{json, Map, Value};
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

fn make_ctx() -> ExecutionContext {
    ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false)
}

fn make_query_spec(database: &str, collection: &str, filter_json: &str) -> DocumentQuerySpec {
    DocumentQuerySpec {
        database: database.to_string(),
        collection: collection.to_string(),
        filter_json: filter_json.to_string(),
        projection_json: None,
        sort_json: None,
        limit: None,
        max_time_ms: None,
    }
}

// ===========================================================================
// 1. H10: Cosmos DB UTF-8 char-boundary safety in build_cosmos_query_payload
// ===========================================================================

#[test]
fn h10_cosmos_filter_multibyte_utf8_prefix_never_panics() {
    // Byte offset 6 falls in the middle of a multi-byte UTF-8 character for these inputs.
    for input in [
        "あいう",
        "a日本語",
        "🦀あいう",
        "🔥SELECT * FROM c",
        "ééééé",
        "SELECTIVE",
    ] {
        let spec = make_query_spec("appdb", "orders", input);
        let err = build_cosmos_query_payload(&spec).unwrap_err();
        assert!(
            matches!(err, CairnError::InvalidInput(_)),
            "expected InvalidInput for `{input}`, got {err:?}"
        );
    }

    // Valid raw SELECT queries (case-insensitive, with whitespace or `*`) still work cleanly.
    for raw_sql in [
        "SELECT * FROM c WHERE c.name = '日本語'",
        "select\tTOP 5 * from c",
        "Select\nVALUE c.id FROM c",
        "SELECT* FROM c",
    ] {
        let spec = make_query_spec("appdb", "orders", raw_sql);
        let payload = build_cosmos_query_payload(&spec).unwrap();
        assert_eq!(payload["query"], raw_sql);
        assert_eq!(payload["parameters"], json!([]));
    }
}

// ===========================================================================
// 2. H11: Empty `$or: []` / `$and: []` / `$nor: []` semantics (Cosmos + Firestore)
// ===========================================================================

#[test]
fn h11_cosmos_empty_logical_operators_have_exact_boolean_semantics() {
    // Empty `$or: []` MUST match 0 documents (explicit false predicate), never unfiltered scan!
    let or_empty =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"$or":[]}"#)).unwrap();
    assert_eq!(or_empty["query"], "SELECT * FROM c WHERE 1 = 0");
    assert_eq!(or_empty["parameters"], json!([]));

    // Nested `{$and: [{status: "ok"}, {$or: []}]}` MUST also match 0 documents.
    let nested_and_or_empty = build_cosmos_query_payload(&make_query_spec(
        "db",
        "c",
        r#"{"$and":[{"status":"ok"},{"$or":[]}]}"#,
    ))
    .unwrap();
    assert_eq!(nested_and_or_empty["query"], "SELECT * FROM c WHERE 1 = 0");
    assert_eq!(nested_and_or_empty["parameters"], json!([]));

    // Sibling field + `$or: []` -> 0 documents.
    let sibling_or_empty =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"status":"ok","$or":[]}"#))
            .unwrap();
    assert_eq!(sibling_or_empty["query"], "SELECT * FROM c WHERE 1 = 0");

    // Empty `$and: []` and `$nor: []` are vacuously true (no WHERE restriction).
    let and_empty =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"$and":[]}"#)).unwrap();
    assert_eq!(and_empty["query"], "SELECT * FROM c");

    let nor_empty =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"$nor":[]}"#)).unwrap();
    assert_eq!(nor_empty["query"], "SELECT * FROM c");

    // `$nor: [{}]` is NOT(true) = false; `$nor: [{$or: []}]` is NOT(false) = true.
    let nor_true =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"$nor":[{}]}"#)).unwrap();
    assert_eq!(nor_true["query"], "SELECT * FROM c WHERE 1 = 0");

    let nor_false =
        build_cosmos_query_payload(&make_query_spec("db", "c", r#"{"$nor":[{"$or":[]}]}"#))
            .unwrap();
    assert_eq!(nor_false["query"], "SELECT * FROM c");

    // Non-empty `$nor` negates the disjunction cleanly.
    let nor_pred = build_cosmos_query_payload(&make_query_spec(
        "db",
        "c",
        r#"{"$nor":[{"status":"deleted"},{"archived":true}]}"#,
    ))
    .unwrap();
    let nor_sql = nor_pred["query"].as_str().unwrap();
    assert!(nor_sql.contains("WHERE NOT ("));
    assert!(nor_sql.contains(" OR "));
    assert_eq!(nor_pred["parameters"].as_array().unwrap().len(), 2);

    // `$or` containing an empty `{}` branch is unconditionally true.
    let or_with_true = build_cosmos_query_payload(&make_query_spec(
        "db",
        "c",
        r#"{"$or":[{"status":"ok"},{}]}"#,
    ))
    .unwrap();
    assert_eq!(or_with_true["query"], "SELECT * FROM c");

    // `$or` containing an unsatisfiable branch alongside a satisfiable branch keeps the real branch.
    let or_with_false = build_cosmos_query_payload(&make_query_spec(
        "db",
        "c",
        r#"{"$or":[{"$or":[]},{"status":"ok"}]}"#,
    ))
    .unwrap();
    assert_eq!(
        or_with_false["query"],
        "SELECT * FROM c WHERE ((c[\"status\"] = @p0))"
    );
}

#[tokio::test]
async fn h11_firestore_empty_or_short_circuits_and_never_matches_all_documents() {
    // 1. Unit checks on compile_firestore_structured_query & build_firestore_structured_query
    for impossible in [
        r#"{"$or":[]}"#,
        r#"{"$and":[{"status":"ok"},{"$or":[]}]}"#,
        r#"{"status":"ok","$or":[]}"#,
        r#"{"$nor":[{}]}"#,
        r#"{"status":{"$in":[]}}"#,
        r#"{"$or":[{"$or":[]},{"status":{"$in":[]}}]}"#,
    ] {
        let spec = make_query_spec("(default)", "users", impossible);
        assert_eq!(
            compile_firestore_structured_query(&spec).unwrap(),
            CompiledFirestoreQuery::MatchNone,
            "expected MatchNone for `{impossible}`"
        );
        let sq_body = build_firestore_structured_query(&spec).unwrap();
        let sq = &sq_body["structuredQuery"];
        assert!(
            sq.get("where").is_some(),
            "build_firestore_structured_query must NOT drop `where` for `{impossible}`"
        );
        assert_eq!(sq["limit"], 0);
    }

    // `$and: []`, `$nor: []`, `$or: [{}]`, `$nin: []` are vacuously true (no `where` clause).
    for tautology in [
        r#"{"$and":[]}"#,
        r#"{"$nor":[]}"#,
        r#"{"$nor":[{"$or":[]}]}"#,
        r#"{"$or":[{"status":"ok"},{}]}"#,
        r#"{"status":{"$nin":[]}}"#,
    ] {
        let spec = make_query_spec("(default)", "users", tautology);
        let CompiledFirestoreQuery::Query(body) =
            compile_firestore_structured_query(&spec).unwrap()
        else {
            panic!("expected Query for tautology `{tautology}`");
        };
        assert!(body["structuredQuery"].get("where").is_none());
    }

    // Non-empty `$nor` with real predicates is rejected explicitly (Firestore has no NOT composite).
    assert!(matches!(
        compile_firestore_structured_query(&make_query_spec(
            "(default)",
            "users",
            r#"{"$nor":[{"status":"deleted"}]}"#,
        )),
        Err(CairnError::InvalidInput(_))
    ));

    // 2. Live E2E: `FirestoreDriver::execute_find` short-circuits `$or: []` with 0 rows & 0 queries.
    let dir = tempdir().unwrap();
    let run_query_hits = Arc::new(AtomicUsize::new(0));
    let run_query_hits_srv = Arc::clone(&run_query_hits);
    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let hits = Arc::clone(&run_query_hits_srv);
        Box::pin(async move {
            if req.path_and_query.ends_with(":listCollectionIds") {
                return MockHttpResponse::json(200, json!({ "collectionIds": ["users"] }));
            }
            hits.fetch_add(1, Ordering::SeqCst);
            MockHttpResponse::json(
                200,
                json!([{
                    "document": {
                        "name": "projects/p/databases/(default)/documents/users/u1",
                        "fields": { "status": { "stringValue": "ok" } }
                    }
                }]),
            )
        })
    });
    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = FirestoreDriver::connect(FirestoreConnectOptions {
        project_id: "p".to_string(),
        database_id: DEFAULT_FIRESTORE_DATABASE.to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        auth: FirestoreAuth::Emulator,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx();
    for filter in [r#"{"$or":[]}"#, r#"{"$and":[{"status":"ok"},{"$or":[]}]}"#] {
        let out = driver
            .execute_find(&ctx, make_query_spec("(default)", "users", filter))
            .await
            .unwrap();
        assert_eq!(
            out.handle.total_items, 0,
            "filter `{filter}` must return 0 docs"
        );
    }
    assert_eq!(
        run_query_hits.load(Ordering::SeqCst),
        0,
        "unsatisfiable Firestore filter must short-circuit without sending `:runQuery`"
    );
}

// ===========================================================================
// 3. H12: Firestore documents with user fields named `_id` / `_name`
// ===========================================================================

#[test]
fn h12_firestore_preserves_authoritative_metadata_and_round_trips_colliding_user_fields() {
    let raw_doc = json!({
        "name": "projects/demo/databases/(default)/documents/users/real-doc-id-42",
        "createTime": "2026-01-01T00:00:00Z",
        "updateTime": "2026-01-02T12:00:00Z",
        "fields": {
            "_id": { "stringValue": "legacy-mongo-id-999" },
            "_name": { "stringValue": "Custom Display Name" },
            "_createTime": { "integerValue": "1700000000" },
            "$firestoreUserFields": { "stringValue": "literal-collision" },
            "title": { "stringValue": "Engineer" }
        }
    });

    let decoded = firestore_document_to_ext_json(&raw_doc).unwrap();
    // Authoritative Firestore identity & timestamps MUST NOT be overwritten by user fields.
    assert_eq!(decoded["_id"], "real-doc-id-42");
    assert_eq!(
        decoded["_name"],
        "projects/demo/databases/(default)/documents/users/real-doc-id-42"
    );
    assert_eq!(decoded["_createTime"], "2026-01-01T00:00:00Z");
    assert_eq!(decoded["_updateTime"], "2026-01-02T12:00:00Z");
    assert_eq!(decoded["title"], "Engineer");

    // Colliding user fields are preserved losslessly under FIRESTORE_USER_FIELDS_KEY.
    let preserved = decoded[FIRESTORE_USER_FIELDS_KEY].as_object().unwrap();
    assert_eq!(preserved["_id"], "legacy-mongo-id-999");
    assert_eq!(preserved["_name"], "Custom Display Name");
    assert_eq!(preserved["_createTime"], 1_700_000_000);
    assert_eq!(preserved["$firestoreUserFields"], "literal-collision");

    // Re-encoding recovers BOTH the real Firestore document ID AND every colliding user field!
    let (opt_id, fields) = ext_json_to_firestore_fields(decoded.as_object().unwrap()).unwrap();
    assert_eq!(opt_id.as_deref(), Some("real-doc-id-42"));
    assert_eq!(fields["_id"]["stringValue"], "legacy-mongo-id-999");
    assert_eq!(fields["_name"]["stringValue"], "Custom Display Name");
    assert_eq!(fields["_createTime"]["integerValue"], "1700000000");
    assert_eq!(
        fields["$firestoreUserFields"]["stringValue"],
        "literal-collision"
    );
    assert_eq!(fields["title"]["stringValue"], "Engineer");
    assert!(!fields.contains_key("_updateTime"));

    // Normal document without colliding user fields does NOT emit FIRESTORE_USER_FIELDS_KEY.
    let clean_doc = json!({
        "name": "projects/demo/databases/(default)/documents/users/u-clean",
        "fields": { "email": { "stringValue": "a@example.com" } }
    });
    let clean_ext = firestore_document_to_ext_json(&clean_doc).unwrap();
    assert!(clean_ext.get(FIRESTORE_USER_FIELDS_KEY).is_none());
}

// ===========================================================================
// 4. Conditional High: Firestore `structuredQuery` passthrough scoping
// ===========================================================================

#[tokio::test]
async fn firestore_structured_query_passthrough_enforces_spec_collection_scoping() {
    // 1. Omitted `from` is strictly bound to `spec.collection`.
    let omitted_from = make_query_spec(
        "(default)",
        "public_items",
        r#"{"structuredQuery":{"limit":5}}"#,
    );
    let bound = build_firestore_structured_query(&omitted_from).unwrap();
    assert_eq!(
        bound["structuredQuery"]["from"],
        json!([{ "collectionId": "public_items" }])
    );

    // 2. Matching `from` (and explicit `allDescendants: false`) is allowed, including subcollections.
    let matching = make_query_spec(
        "(default)",
        "users/u1/orders",
        r#"{"structuredQuery":{"from":[{"collectionId":"orders","allDescendants":false}]}}"#,
    );
    assert!(build_firestore_structured_query(&matching).is_ok());

    // 3. Different `collectionId` -> PolicyDenied!
    let cross_coll = make_query_spec(
        "(default)",
        "public_items",
        r#"{"structuredQuery":{"from":[{"collectionId":"other_secret_collection"}]}}"#,
    );
    assert!(matches!(
        build_firestore_structured_query(&cross_coll),
        Err(CairnError::PolicyDenied(_))
    ));

    // 4. Multi-entry `from` where a second entry targets another collection -> PolicyDenied!
    let multi_bypass = make_query_spec(
        "(default)",
        "public_items",
        r#"{"structuredQuery":{"from":[{"collectionId":"public_items"},{"collectionId":"other_secret_collection"}]}}"#,
    );
    assert!(matches!(
        build_firestore_structured_query(&multi_bypass),
        Err(CairnError::PolicyDenied(_))
    ));

    // 5. `allDescendants: true` collection-group bypass -> PolicyDenied!
    let all_desc = make_query_spec(
        "(default)",
        "public_items",
        r#"{"structuredQuery":{"from":[{"collectionId":"public_items","allDescendants":true}]}}"#,
    );
    assert!(matches!(
        build_firestore_structured_query(&all_desc),
        Err(CairnError::PolicyDenied(_))
    ));

    // 6. Malformed or empty `from` -> InvalidInput!
    for malformed in [
        r#"{"structuredQuery":{"from":[]}}"#,
        r#"{"structuredQuery":{"from":"public_items"}}"#,
        r#"{"structuredQuery":{"from":[{}]}}"#,
        r#"{"structuredQuery":{"from":[{"collectionId":"public_items","allDescendants":"yes"}]}}"#,
    ] {
        let spec = make_query_spec("(default)", "public_items", malformed);
        assert!(
            matches!(
                build_firestore_structured_query(&spec),
                Err(CairnError::InvalidInput(_))
            ),
            "expected InvalidInput for `{malformed}`"
        );
    }

    // 7. Live E2E confirms cross-collection passthrough is rejected BEFORE touching the network.
    let dir = tempdir().unwrap();
    let query_calls = Arc::new(AtomicUsize::new(0));
    let query_calls_srv = Arc::clone(&query_calls);
    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let calls = Arc::clone(&query_calls_srv);
        Box::pin(async move {
            if req.path_and_query.ends_with(":listCollectionIds") {
                return MockHttpResponse::json(200, json!({ "collectionIds": ["public_items"] }));
            }
            calls.fetch_add(1, Ordering::SeqCst);
            MockHttpResponse::json(200, json!([]))
        })
    });
    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = FirestoreDriver::connect(FirestoreConnectOptions {
        project_id: "demo-proj".to_string(),
        database_id: DEFAULT_FIRESTORE_DATABASE.to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        auth: FirestoreAuth::Emulator,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx();
    let err = driver.execute_find(&ctx, cross_coll).await.unwrap_err();
    assert!(matches!(err, CairnError::PolicyDenied(_)));
    assert_eq!(query_calls.load(Ordering::SeqCst), 0);
}

// ===========================================================================
// 5. Cosmos DB Medium fixes: concurrent refresh-token race, `_id` insert, replace guard
// ===========================================================================

#[tokio::test]
async fn cosmos_concurrent_entra_refresh_token_race_is_serialized_single_flight() {
    let dir = tempdir().unwrap();
    let token_calls = Arc::new(AtomicUsize::new(0));
    let token_calls_srv = Arc::clone(&token_calls);
    let seen_refresh_tokens = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_rt_srv = Arc::clone(&seen_refresh_tokens);

    let entra_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let calls = Arc::clone(&token_calls_srv);
        let seen = Arc::clone(&seen_rt_srv);
        Box::pin(async move {
            // Artificial delay widens the race window so concurrent tasks collide on the lock.
            tokio::time::sleep(Duration::from_millis(40)).await;
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let body = String::from_utf8_lossy(&req.body).into_owned();
            seen.lock().unwrap().push(body);
            MockHttpResponse::json(
                200,
                json!({
                    "access_token": format!("aad-token-{n}"),
                    "refresh_token": format!("rolling-rt-v{}", n + 1),
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }),
            )
        })
    });
    let (entra_port, _) = spawn_mock_http_server(entra_handler).await;

    // Accept aad-token-1 only during initial connect, then force a 401 storm across all
    // concurrent tasks so only aad-token-2 is accepted afterwards.
    let connected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let connected_srv = Arc::clone(&connected);
    let cosmos_handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let is_connected = Arc::clone(&connected_srv);
        Box::pin(async move {
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            if !is_connected.load(Ordering::SeqCst) {
                assert!(auth.contains("aad-token-1"));
                return MockHttpResponse::json(200, json!({ "Databases": [{ "id": "db1" }] }));
            }
            if auth.contains("aad-token-1") {
                return MockHttpResponse::json(401, json!({ "message": "token expired" }));
            }
            assert!(
                auth.contains("aad-token-2"),
                "expected single rotated token aad-token-2, got {auth}"
            );
            MockHttpResponse::json(200, json!({ "Databases": [{ "id": "db1" }] }))
        })
    });
    let (cosmos_port, _) = spawn_mock_http_server(cosmos_handler).await;

    let driver = Arc::new(
        CosmosDbDriver::connect(CosmosDbConnectOptions {
            endpoint_url: format!("http://127.0.0.1:{cosmos_port}"),
            default_database: Some("db1".to_string()),
            auth: CosmosDbAuth::EntraRefreshToken {
                tenant_id: "tenant-1".to_string(),
                client_id: "client-1".to_string(),
                refresh_token: SecretString::new("rolling-rt-v1"),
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
        .unwrap(),
    );

    assert_eq!(token_calls.load(Ordering::SeqCst), 1);
    connected.store(true, Ordering::SeqCst);

    // Launch 8 concurrent requests that all hit 401 simultaneously with aad-token-1.
    let mut handles = Vec::new();
    for _ in 0..8 {
        let drv = Arc::clone(&driver);
        handles.push(tokio::spawn(async move {
            let ctx = make_ctx();
            drv.list_databases(&ctx).await
        }));
    }
    for h in handles {
        let dbs = h.await.unwrap().unwrap();
        assert_eq!(dbs, vec!["db1".to_string()]);
    }

    // Token refresh MUST have fired ONLY ONCE for the 8-way concurrent 401 storm (1 initial + 1 refresh = 2).
    assert_eq!(token_calls.load(Ordering::SeqCst), 2);
    let rts = seen_refresh_tokens.lock().unwrap();
    assert_eq!(rts.len(), 2);
    assert!(rts[0].contains("refresh_token=rolling-rt-v1"));
    assert!(rts[1].contains("refresh_token=rolling-rt-v2"));
}

#[tokio::test]
async fn cosmos_underscore_id_insert_maps_to_id_and_replace_guards_partition_key_and_id() {
    let dir = tempdir().unwrap();
    let key_b64 =
        base64::engine::general_purpose::STANDARD.encode(b"0123456789abcdef0123456789abcdef");
    let posted_docs = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let posted_srv = Arc::clone(&posted_docs);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let posted = Arc::clone(&posted_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/dbs") => {
                    MockHttpResponse::json(200, json!({ "Databases": [{ "id": "appdb" }] }))
                }
                ("GET", "/dbs/appdb/colls/orders") => MockHttpResponse::json(
                    200,
                    json!({
                        "id": "orders",
                        "partitionKey": { "paths": ["/tenant/id"], "kind": "Hash" }
                    }),
                ),
                ("POST", "/dbs/appdb/colls/orders/docs") => {
                    let pk = req
                        .headers
                        .get("x-ms-documentdb-partitionkey")
                        .cloned()
                        .unwrap_or_default();
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    posted.lock().unwrap().push((pk, body.clone()));
                    MockHttpResponse::json(201, body)
                }
                _ => MockHttpResponse::json(404, json!({ "code": "NotFound" })),
            }
        })
    });
    let (port, _) = spawn_mock_http_server(handler).await;

    let driver = CosmosDbDriver::connect(CosmosDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        default_database: Some("appdb".to_string()),
        auth: CosmosDbAuth::MasterKey(SecretString::new(key_b64)),
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx();

    // 1. `_id`-only insert maps `_id` -> Cosmos `id` instead of generating a random UUID.
    let returned_id = driver
        .insert_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "_id": "ord-from-underscore", "tenant": { "id": "t1" }, "amount": 42 })
                .to_string(),
        )
        .await
        .unwrap();
    assert_eq!(returned_id, "ord-from-underscore");
    {
        let docs = posted_docs.lock().unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].0, "[\"t1\"]");
        assert_eq!(docs[0].1["id"], "ord-from-underscore");
        assert!(docs[0].1.get("_id").is_none());
    }

    // Also works via `apply_document_mutations` Insert & Upsert.
    let summary = driver
        .apply_document_mutations(
            &ctx,
            "appdb",
            "orders",
            &[
                CosmosDocumentMutation::Insert {
                    document_json: json!({ "_id": "mut-ins-1", "tenant": { "id": "t1" } })
                        .to_string(),
                    partition_key_json: None,
                },
                CosmosDocumentMutation::Upsert {
                    document_json: json!({ "_id": "mut-ins-1", "tenant": { "id": "t1" }, "v": 2 })
                        .to_string(),
                    partition_key_json: None,
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(summary.inserted, 1);
    assert_eq!(summary.upserted, 1);
    {
        let docs = posted_docs.lock().unwrap();
        assert_eq!(docs[1].1["id"], "mut-ins-1");
        assert_eq!(docs[2].1["id"], "mut-ins-1");
    }

    let posts_before_guards = posted_docs.lock().unwrap().len();

    // 2. replace_document MUST reject partition key mutation (would otherwise silently upsert a duplicate in t2!).
    let pk_change = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t1" } }).to_string(),
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t2" }, "amount": 99 })
                .to_string(),
        )
        .await;
    assert!(matches!(pk_change, Err(CairnError::InvalidInput(_))));

    // 3. replace_document MUST reject omitting non-`/id` partition key in filter while setting it in replacement.
    let missing_filter_pk = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-from-underscore" }).to_string(),
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t2" } }).to_string(),
        )
        .await;
    assert!(matches!(
        missing_filter_pk,
        Err(CairnError::InvalidInput(_))
    ));

    // 4. replace_document MUST reject `_id` mutation and non-string `id`.
    let uid_change = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t1" } }).to_string(),
            &json!({ "_id": "different-id", "tenant": { "id": "t1" } }).to_string(),
        )
        .await;
    assert!(matches!(uid_change, Err(CairnError::InvalidInput(_))));

    let non_string_id = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t1" } }).to_string(),
            &json!({ "id": 12345, "tenant": { "id": "t1" } }).to_string(),
        )
        .await;
    assert!(matches!(non_string_id, Err(CairnError::InvalidInput(_))));

    // None of those rejected replace calls may have sent an HTTP POST.
    assert_eq!(posted_docs.lock().unwrap().len(), posts_before_guards);

    // 5. replace_document with omitted partition key in replacement injects the filter's PK cleanly.
    let ok_replace = driver
        .replace_document(
            &ctx,
            "appdb",
            "orders",
            &json!({ "id": "ord-from-underscore", "tenant": { "id": "t1" } }).to_string(),
            &json!({ "amount": 555 }).to_string(),
        )
        .await
        .unwrap();
    assert_eq!(ok_replace, 1);
    {
        let docs = posted_docs.lock().unwrap();
        let (pk_hdr, body) = docs.last().unwrap();
        assert_eq!(pk_hdr, "[\"t1\"]");
        assert_eq!(body["id"], "ord-from-underscore");
        assert_eq!(body["tenant"]["id"], "t1");
        assert_eq!(body["amount"], 555);
    }
}

// ===========================================================================
// 6. Firestore `replace_document` guard against ID / resource path mismatch
// ===========================================================================

#[tokio::test]
async fn firestore_replace_document_guards_against_id_and_path_mismatch_and_preserves_user_id() {
    let dir = tempdir().unwrap();
    let patched_bodies = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let patched_srv = Arc::clone(&patched_bodies);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let patched = Arc::clone(&patched_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                (
                    "POST",
                    "/v1/projects/demo-proj/databases/%28default%29/documents:listCollectionIds",
                ) => MockHttpResponse::json(200, json!({ "collectionIds": ["users"] })),
                ("PATCH", p) => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    patched.lock().unwrap().push((p.to_string(), body.clone()));
                    MockHttpResponse::json(
                        200,
                        json!({
                            "name": "projects/demo-proj/databases/(default)/documents/users/u1",
                            "fields": body["fields"]
                        }),
                    )
                }
                _ => MockHttpResponse::json(404, json!({ "error": { "status": "NOT_FOUND" } })),
            }
        })
    });
    let (port, _) = spawn_mock_http_server(handler).await;

    let driver = FirestoreDriver::connect(FirestoreConnectOptions {
        project_id: "demo-proj".to_string(),
        database_id: DEFAULT_FIRESTORE_DATABASE.to_string(),
        endpoint_url: Some(format!("http://127.0.0.1:{port}")),
        auth: FirestoreAuth::Emulator,
        tunnel_local_addr: None,
        tls: TlsConfig::default(),
        read_only: false,
        air_gapped: true,
        connect_timeout_ms: Some(5_000),
        io_timeout_ms: Some(5_000),
        spill_dir: Some(dir.path().to_path_buf()),
    })
    .await
    .unwrap();

    let ctx = make_ctx();

    // 1. Replacement `_id` differs from filter `_id` -> rejected.
    assert!(matches!(
        driver
            .replace_document(
                &ctx,
                "(default)",
                "users",
                r#"{"_id":"u1"}"#,
                r#"{"_id":"u2","name":"hijack"}"#,
            )
            .await,
        Err(CairnError::InvalidInput(_))
    ));

    // 2. Replacement `_name` points to another collection -> rejected.
    assert!(matches!(
        driver
            .replace_document(
                &ctx,
                "(default)",
                "users",
                r#"{"_id":"u1"}"#,
                r#"{"_name":"projects/demo-proj/databases/(default)/documents/secrets/u1","name":"x"}"#,
            )
            .await,
        Err(CairnError::InvalidInput(_))
    ));

    // 3. Filter `_name` points to another collection -> rejected.
    assert!(matches!(
        driver
            .replace_document(
                &ctx,
                "(default)",
                "users",
                r#"{"_name":"projects/demo-proj/databases/(default)/documents/secrets/u1"}"#,
                r#"{"name":"x"}"#,
            )
            .await,
        Err(CairnError::InvalidInput(_))
    ));

    // 4. Patch mutation with mismatched `_id` -> rejected.
    assert!(matches!(
        driver
            .apply_document_mutations(
                &ctx,
                "(default)",
                "users",
                &[FirestoreDocumentMutation::Patch {
                    document_id: "u1".to_string(),
                    document_json: r#"{"_id":"u999","name":"wrong"}"#.to_string(),
                }],
            )
            .await,
        Err(CairnError::InvalidInput(_))
    ));

    // None of the rejected operations sent any PATCH request.
    assert!(patched_bodies.lock().unwrap().is_empty());

    // 5. Valid round-tripped doc with matching `_id`/`_name` AND colliding user `_id` succeeds!
    let roundtrip_doc = json!({
        "_id": "u1",
        "_name": "projects/demo-proj/databases/(default)/documents/users/u1",
        "name": "Alice",
        FIRESTORE_USER_FIELDS_KEY: {
            "_id": "user-field-id-77",
            "_name": "user-field-name"
        }
    });
    assert_eq!(
        driver
            .replace_document(
                &ctx,
                "(default)",
                "users",
                r#"{"_id":"u1"}"#,
                &roundtrip_doc.to_string(),
            )
            .await
            .unwrap(),
        1
    );
    let patches = patched_bodies.lock().unwrap();
    assert_eq!(patches.len(), 1);
    assert!(patches[0].0.ends_with("/documents/users/u1"));
    assert_eq!(patches[0].1["fields"]["name"]["stringValue"], "Alice");
    assert_eq!(
        patches[0].1["fields"]["_id"]["stringValue"],
        "user-field-id-77"
    );
    assert_eq!(
        patches[0].1["fields"]["_name"]["stringValue"],
        "user-field-name"
    );
}

// ===========================================================================
// 7. Elasticsearch `limit: None` continuation pagination (`search_after` + `from` fallback)
// ===========================================================================

#[tokio::test]
async fn elasticsearch_limit_none_paginates_past_100_docs_via_search_after_and_from_fallback() {
    // 1. Unit checks on paginated plan builder & helpers
    let plan_none = build_es_paginated_search_plan(&make_query_spec("c", "logs", "{}")).unwrap();
    assert_eq!(plan_none.target_limit, None);
    assert_eq!(plan_none.body["size"], 100);
    assert!(plan_none.body.get("sort").is_some());

    let plan_dsl_size = build_es_paginated_search_plan(&make_query_spec(
        "c",
        "logs",
        r#"{"query":{"match_all":{}},"size":15}"#,
    ))
    .unwrap();
    assert_eq!(plan_dsl_size.target_limit, Some(15));
    assert_eq!(plan_dsl_size.body["size"], 15);

    let mut custom_sort = Map::new();
    custom_sort.insert("sort".to_string(), json!([{ "created_at": "desc" }]));
    ensure_es_deterministic_sort(&mut custom_sort);
    assert_eq!(
        custom_sort["sort"],
        json!([{ "created_at": "desc" }, { "_doc": "asc" }])
    );
    // Calling again does not duplicate `_doc`.
    ensure_es_deterministic_sort(&mut custom_sort);
    assert_eq!(custom_sort["sort"].as_array().unwrap().len(), 2);

    assert_eq!(
        extract_es_last_hit_sort(&json!({ "hits": { "hits": [{ "sort": [1.0, 99] }] } })),
        Some(vec![json!(1.0), json!(99)])
    );
    assert_eq!(
        extract_es_exact_total_hits(
            &json!({ "hits": { "total": { "value": 250, "relation": "eq" } } })
        ),
        Some(250)
    );
    assert_eq!(
        extract_es_exact_total_hits(
            &json!({ "hits": { "total": { "value": 10000, "relation": "gte" } } })
        ),
        None
    );

    // 2. Live E2E: `search_after` continuation across 3 pages (100 + 100 + 50 = 250 docs)
    let dir = tempdir().unwrap();
    let seen_bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_srv = Arc::clone(&seen_bodies);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let seen = Arc::clone(&seen_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => MockHttpResponse::json(
                    200,
                    json!({ "name": "n1", "cluster_name": "c", "version": { "number": "8.15.0" } }),
                ),
                ("POST", "/logs_search_after/_search") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    seen.lock().unwrap().push(body.clone());
                    let start = body
                        .get("search_after")
                        .and_then(|sa| sa.get(1))
                        .and_then(Value::as_u64)
                        .map_or(0, |last| last + 1);
                    let size = body.get("size").and_then(Value::as_u64).unwrap_or(100);
                    let total = 250u64;
                    let end = (start + size).min(total);
                    let hits: Vec<Value> = (start..end)
                        .map(|i| {
                            json!({
                                "_index": "logs_search_after",
                                "_id": format!("doc-{i:03}"),
                                "_score": 1.0,
                                "sort": [1.0, i],
                                "_source": { "seq": i }
                            })
                        })
                        .collect();
                    MockHttpResponse::json(
                        200,
                        json!({
                            "hits": {
                                "total": { "value": total, "relation": "gte" },
                                "hits": hits
                            }
                        }),
                    )
                }
                ("POST", "/logs_from_fallback/_search") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    let start = body.get("from").and_then(Value::as_u64).unwrap_or(0);
                    let size = body.get("size").and_then(Value::as_u64).unwrap_or(100);
                    let total = 230u64;
                    let end = (start + size).min(total);
                    // Intentionally omit `sort` on hits to exercise `from`/`size` fallback!
                    let hits: Vec<Value> = (start..end)
                        .map(|i| {
                            json!({
                                "_index": "logs_from_fallback",
                                "_id": format!("fb-{i:03}"),
                                "_source": { "seq": i }
                            })
                        })
                        .collect();
                    MockHttpResponse::json(200, json!({ "hits": { "hits": hits } }))
                }
                ("POST", "/logs_cancel/_search") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    let start = body
                        .get("search_after")
                        .and_then(|sa| sa.get(1))
                        .and_then(Value::as_u64)
                        .map_or(0, |last| last + 1);
                    if start > 0 {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    let hits: Vec<Value> = (start..start + 100)
                        .map(|i| {
                            json!({
                                "_index": "logs_cancel",
                                "_id": format!("c-{i}"),
                                "sort": [1.0, i],
                                "_source": { "seq": i }
                            })
                        })
                        .collect();
                    MockHttpResponse::json(200, json!({ "hits": { "hits": hits } }))
                }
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

    let ctx = make_ctx();
    let doc = driver.document().unwrap();

    // `limit: None` streams all 250 docs via `search_after` across 3 pages!
    let out = doc
        .execute_find(&ctx, make_query_spec("c", "logs_search_after", "{}"))
        .await
        .unwrap();
    assert_eq!(out.handle.total_items, 250);
    let last_line = out.handle.read_slice(249, 1).unwrap();
    let last_doc: Value = serde_json::from_str(&last_line[0]).unwrap();
    assert_eq!(last_doc["_id"], "doc-249");
    assert_eq!(last_doc["seq"], 249);
    {
        let bodies = seen_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        assert!(bodies[0].get("search_after").is_none());
        assert_eq!(bodies[1]["search_after"], json!([1.0, 99]));
        assert!(bodies[1].get("from").is_none());
        assert_eq!(bodies[2]["search_after"], json!([1.0, 199]));
    }

    // `limit: None` also paginates all 230 docs via `from`/`size` fallback when hits lack `sort`.
    let fb_out = doc
        .execute_find(&ctx, make_query_spec("c", "logs_from_fallback", "{}"))
        .await
        .unwrap();
    assert_eq!(fb_out.handle.total_items, 230);
    let fb_last: Value =
        serde_json::from_str(&fb_out.handle.read_slice(229, 1).unwrap()[0]).unwrap();
    assert_eq!(fb_last["_id"], "fb-229");

    // Cancellation mid-pagination aborts cleanly on page 2.
    let cancel_ctx = make_ctx();
    let cancel_tok = cancel_ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_tok.cancel();
    });
    let cancelled = doc
        .execute_find(&cancel_ctx, make_query_spec("c", "logs_cancel", "{}"))
        .await;
    assert!(matches!(cancelled, Err(CairnError::Cancelled)));
}

// ===========================================================================
// 8. CouchDB `_all_dbs` pagination (> 500 DBs) & error/cancellation propagation
// ===========================================================================

#[tokio::test]
async fn couchdb_list_collections_paginates_over_500_dbs_and_propagates_errors_and_cancellation() {
    let dir = tempdir().unwrap();
    let all_dbs_calls = Arc::new(AtomicUsize::new(0));
    let dbs_info_calls = Arc::new(AtomicUsize::new(0));
    let dbs_info_mode = Arc::new(AtomicUsize::new(0)); // 0 = ok, 1 = 401 auth err, 2 = 404 legacy fallback

    let all_dbs_srv = Arc::clone(&all_dbs_calls);
    let dbs_info_srv = Arc::clone(&dbs_info_calls);
    let mode_srv = Arc::clone(&dbs_info_mode);

    let all_650: Arc<Vec<String>> = Arc::new((0..650).map(|i| format!("db_{i:04}")).collect());
    let all_650_srv = Arc::clone(&all_650);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let all_dbs_calls = Arc::clone(&all_dbs_srv);
        let dbs_info_calls = Arc::clone(&dbs_info_srv);
        let mode = Arc::clone(&mode_srv);
        let dbs = Arc::clone(&all_650_srv);
        Box::pin(async move {
            match (req.method.as_str(), req.path_and_query.as_str()) {
                ("GET", "/") => {
                    MockHttpResponse::json(200, json!({ "couchdb": "Welcome", "version": "3.4.1" }))
                }
                ("GET", p) if p.starts_with("/_all_dbs") => {
                    all_dbs_calls.fetch_add(1, Ordering::SeqCst);
                    let query = p.split_once('?').map(|(_, q)| q).unwrap_or("");
                    let mut limit: Option<usize> = None;
                    let mut startkey: Option<String> = None;
                    for pair in query.split('&').filter(|s| !s.is_empty()) {
                        if let Some((k, v)) = pair.split_once('=') {
                            if k == "limit" {
                                limit = v.parse::<usize>().ok();
                            } else if k == "startkey" {
                                // Decode %22db_0499%22 -> "db_0499"
                                let unquoted = v.replace("%22", "\"");
                                startkey = serde_json::from_str::<String>(&unquoted).ok();
                            }
                        }
                    }
                    // Mimic real CouchDB inclusive `startkey` + `limit` pagination.
                    let slice: Vec<Value> = dbs
                        .iter()
                        .filter(|name| {
                            startkey
                                .as_ref()
                                .is_none_or(|sk| name.as_str() >= sk.as_str())
                        })
                        .take(limit.unwrap_or(dbs.len()))
                        .cloned()
                        .map(Value::String)
                        .collect();
                    MockHttpResponse::json(200, Value::Array(slice))
                }
                ("POST", "/_dbs_info") => {
                    dbs_info_calls.fetch_add(1, Ordering::SeqCst);
                    match mode.load(Ordering::SeqCst) {
                        1 => MockHttpResponse::json(
                            401,
                            json!({ "error": "unauthorized", "reason": "bad credentials" }),
                        ),
                        2 => MockHttpResponse::json(
                            404,
                            json!({ "error": "not_found", "reason": "endpoint unavailable" }),
                        ),
                        _ => {
                            let body: Value = serde_json::from_slice(&req.body).unwrap();
                            let keys = body["keys"].as_array().unwrap();
                            assert!(
                                keys.len() <= 100,
                                "_dbs_info must be chunked cleanly (got {} keys)",
                                keys.len()
                            );
                            let resp: Vec<Value> = keys
                                .iter()
                                .map(|k| {
                                    let name = k.as_str().unwrap();
                                    let num: u64 = name
                                        .strip_prefix("db_")
                                        .and_then(|s| s.parse().ok())
                                        .unwrap_or(0);
                                    json!({
                                        "key": name,
                                        "info": { "db_name": name, "doc_count": num + 1 }
                                    })
                                })
                                .collect();
                            MockHttpResponse::json(200, Value::Array(resp))
                        }
                    }
                }
                _ => MockHttpResponse::json(404, json!({ "error": "not_found" })),
            }
        })
    });

    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = CouchDbDriver::connect(CouchDbConnectOptions {
        endpoint_url: format!("http://127.0.0.1:{port}"),
        default_database: None,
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

    let ctx = make_ctx();
    let doc = driver.document().unwrap();

    // 1. All 650 databases listed across 2 `_all_dbs` pages and 7 chunked `_dbs_info` calls!
    let colls = doc.list_collections(&ctx).await.unwrap();
    assert_eq!(colls.len(), 650);
    assert_eq!(colls[0].name, "db_0000");
    assert_eq!(colls[0].estimated_document_count, Some(1));
    assert_eq!(colls[649].name, "db_0649");
    assert_eq!(colls[649].estimated_document_count, Some(650));
    assert_eq!(all_dbs_calls.load(Ordering::SeqCst), 2);
    assert_eq!(dbs_info_calls.load(Ordering::SeqCst), 7);

    // 2. Auth failure on `/_dbs_info` MUST propagate instead of being swallowed!
    dbs_info_mode.store(1, Ordering::SeqCst);
    let auth_err = doc.list_collections(&ctx).await.unwrap_err();
    assert!(matches!(auth_err, CairnError::AuthFailed(_)));

    // 3. 404 on `/_dbs_info` (CouchDB < 2.2) degrades gracefully without truncating any of the 650 DBs.
    dbs_info_mode.store(2, Ordering::SeqCst);
    let legacy_colls = doc.list_collections(&ctx).await.unwrap();
    assert_eq!(legacy_colls.len(), 650);
    assert_eq!(legacy_colls[649].name, "db_0649");
    assert_eq!(legacy_colls[649].estimated_document_count, None);

    // 4. Cancelled token propagates `CairnError::Cancelled` cleanly.
    dbs_info_mode.store(0, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled_ctx = make_ctx().with_cancellation_token(cancel);
    assert!(matches!(
        doc.list_collections(&cancelled_ctx).await,
        Err(CairnError::Cancelled)
    ));
}

// ===========================================================================
// 9. DynamoDB: `DescribeTable` errors and cancellation MUST NOT be swallowed
// ===========================================================================

#[tokio::test]
async fn dynamodb_describe_table_errors_and_cancellation_propagate_cleanly() {
    let dir = tempdir().unwrap();
    // 0 = AccessDeniedException, 1 = slow (for cancellation), 2 = ResourceNotFoundException
    let describe_mode = Arc::new(AtomicUsize::new(0));
    let mode_srv = Arc::clone(&describe_mode);

    let handler: MockHttpHandler = Arc::new(move |req: RecordedHttpRequest| {
        let mode = Arc::clone(&mode_srv);
        Box::pin(async move {
            let target = req.headers.get("x-amz-target").cloned().unwrap_or_default();
            match target.as_str() {
                "DynamoDB_20120810.ListTables" => {
                    MockHttpResponse::json(200, json!({ "TableNames": ["orders", "users"] }))
                }
                "DynamoDB_20120810.DescribeTable" => match mode.load(Ordering::SeqCst) {
                    0 => MockHttpResponse::json(
                        403,
                        json!({
                            "__type": "com.amazonaws.dynamodb.v20120810#AccessDeniedException",
                            "message": "User is not authorized to perform: dynamodb:DescribeTable"
                        }),
                    ),
                    1 => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        MockHttpResponse::json(200, json!({ "Table": { "TableName": "orders" } }))
                    }
                    _ => MockHttpResponse::json(
                        400,
                        json!({
                            "__type": "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
                            "message": "Requested resource not found"
                        }),
                    ),
                },
                _ => MockHttpResponse::json(200, json!({})),
            }
        })
    });

    let (port, _) = spawn_mock_http_server(handler).await;
    let driver = DynamoDbDriver::connect(DynamoDbConnectOptions {
        region: "us-east-1".to_string(),
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: None,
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

    let ctx = make_ctx();
    let doc = driver.document().unwrap();

    // 1. AccessDeniedException on DescribeTable propagates from list_collections, server_metrics, and execute_find!
    assert!(matches!(
        doc.list_collections(&ctx).await,
        Err(CairnError::AuthFailed(_))
    ));
    assert!(matches!(
        doc.server_metrics(&ctx).await,
        Err(CairnError::AuthFailed(_))
    ));
    assert!(matches!(
        doc.execute_find(&ctx, make_query_spec("us-east-1", "orders", "{}"))
            .await,
        Err(CairnError::AuthFailed(_))
    ));
    assert!(matches!(
        doc.replace_document(
            &ctx,
            "us-east-1",
            "orders",
            r#"{"id":"1"}"#,
            r#"{"id":"1"}"#
        )
        .await,
        Err(CairnError::AuthFailed(_))
    ));

    // 2. ResourceNotFoundException propagates from delete_document instead of falling back to empty key schema!
    describe_mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        doc.delete_document(&ctx, "us-east-1", "ghost_table", r#"{"id":"1"}"#)
            .await,
        Err(CairnError::NotFound(_))
    ));

    // 3. Cancellation during concurrent DescribeTable propagates immediately for both list_collections & server_metrics!
    describe_mode.store(1, Ordering::SeqCst);
    for is_metrics in [false, true] {
        let cancel_ctx = make_ctx();
        let cancel_tok = cancel_ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_tok.cancel();
        });
        let started = std::time::Instant::now();
        let res_is_cancelled = if is_metrics {
            matches!(
                doc.server_metrics(&cancel_ctx).await,
                Err(CairnError::Cancelled)
            )
        } else {
            matches!(
                doc.list_collections(&cancel_ctx).await,
                Err(CairnError::Cancelled)
            )
        };
        assert!(
            res_is_cancelled,
            "expected Cancelled (is_metrics={is_metrics})"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancellation must abort DescribeTable promptly"
        );
    }
}
