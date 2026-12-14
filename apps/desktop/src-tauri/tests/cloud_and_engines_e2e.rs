//! End-to-end integration & security tests for the 6 new cloud/enterprise engines
//! (DuckDB, Snowflake, AWS Athena, Oracle ORDS, Azure Cosmos DB, Cloud Firestore)
//! and Cloud IAM / Cloud Explorer Tauri IPC commands.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use arrow_ipc::reader::StreamReader;
use base64::Engine as _;
use cairn_core::{
    AzureExplorerEndpoints, CairnError, CloudAuthConfig, CloudAuthMode, CloudProvider,
    ConnectionConfig, CredentialKind, EngineId, EnvironmentTag, Redactor,
};
use cairn_desktop_lib::cloud_commands::{
    detect_gcp_adc_impl, discover_cloud_resources_impl, list_aws_profiles_impl,
    poll_azure_device_login_impl, start_azure_device_login_impl, DiscoverCloudResourcesRequest,
    PollAzureDeviceLoginRequest, StartAzureDeviceLoginRequest,
};
use cairn_desktop_lib::commands::{
    connect_athena_impl, connect_cosmosdb_impl, connect_duckdb_impl, connect_firestore_impl,
    connect_oracle_impl, connect_snowflake_impl, delete_profile_impl, disconnect_source_impl,
    execute_document_find_impl, execute_sql_impl, fetch_arrow_page_impl, fetch_ndjson_page_impl,
    insert_document_impl, introspect_schema_impl, list_collections_impl, save_profile_impl,
    test_connection_impl, ConnectAthenaRequest, ConnectCosmosdbRequest, ConnectDuckdbRequest,
    ConnectFirestoreRequest, ConnectOracleRequest, ConnectSnowflakeRequest,
    ExecuteDocumentFindRequest, ExecuteSqlRequest, SaveProfileRequest, TestConnectionRequest,
};
use cairn_desktop_lib::state::AppState;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

async fn read_http_request(sock: &mut TcpStream) -> Option<(String, String, String, String)> {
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
        201 => "Created",
        204 => "No Content",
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

fn read_ipc_row_count(ipc_bytes: &[u8]) -> usize {
    let reader = StreamReader::try_new(Cursor::new(ipc_bytes), None).unwrap();
    reader
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .iter()
        .map(|b| b.num_rows())
        .sum()
}

// ===========================================================================
// 1. Air-Gap, Capabilities, Redactor & Opaque Azure Device Handle Security
// ===========================================================================

#[test]
fn capabilities_default_remains_strictly_core_default_only() {
    let raw = include_str!("../capabilities/default.json");
    let cap: Value = serde_json::from_str(raw).unwrap();
    let perms = cap["permissions"].as_array().unwrap();
    assert_eq!(perms.len(), 1);
    assert_eq!(perms[0].as_str(), Some("core:default"));
}

#[tokio::test]
async fn air_gap_blocks_cloud_auth_and_cloud_explorer_on_external_endpoints() {
    let dir = tempdir().unwrap();
    let policy_path = dir.path().join("airgap.json");
    std::fs::write(&policy_path, r#"{"forceAirGapped": true}"#).unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill"))
        .unwrap()
        .with_enterprise_policy_path(policy_path);

    // 1. start_azure_device_login blocked in Air-Gapped mode
    let start_err = start_azure_device_login_impl(
        &state,
        StartAzureDeviceLoginRequest {
            tenant_id: "contoso-tenant".to_string(),
            client_id: "00000000-0000-0000-0000-000000000001".to_string(),
            scope: None,
            authority_url_override: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(start_err, CairnError::PolicyDenied(_)));

    // 2. poll_azure_device_login blocked in Air-Gapped mode
    let poll_err = poll_azure_device_login_impl(
        &state,
        PollAzureDeviceLoginRequest {
            device_code_handle: Uuid::new_v4(),
            tenant_id: "contoso-tenant".to_string(),
            client_id: "00000000-0000-0000-0000-000000000001".to_string(),
            profile_id: None,
            scope: None,
            authority_url_override: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(poll_err, CairnError::PolicyDenied(_)));

    // 3. discover_cloud_resources blocked for AWS, GCP, and Azure on external endpoints
    for provider in [CloudProvider::Aws, CloudProvider::Gcp, CloudProvider::Azure] {
        let disc_err = discover_cloud_resources_impl(
            &state,
            DiscoverCloudResourcesRequest {
                provider,
                aws_profile: Some("default".to_string()),
                aws_region: Some("us-east-1".to_string()),
                aws_role_arn: None,
                aws_access_key_id: None,
                aws_secret_access_key: None,
                aws_session_token: None,
                gcp_project_id: Some("demo-proj".to_string()),
                gcp_service_account_json: None,
                azure_tenant_id: Some("tenant-1".to_string()),
                azure_client_id: Some("client-1".to_string()),
                azure_subscription_id: Some("sub-1".to_string()),
                azure_client_secret: None,
                azure_session_token_id: None,
                azure_auth_mode: Some("device_code".to_string()),
                profile_id: None,
                aws_endpoints: None,
                gcp_endpoints: None,
                azure_endpoints: None,
                gcp_token_uri_override: None,
                azure_authority_url_override: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(disc_err, CairnError::PolicyDenied(_)),
            "expected PolicyDenied for {provider:?} in Air-Gap mode, got: {disc_err:?}"
        );
    }

    // 4. Online state rejects non-loopback custom endpoint overrides (SSRF guard)
    let online_state = AppState::in_memory_for_test(dir.path().join("spill-online")).unwrap();
    let ssrf_err = start_azure_device_login_impl(
        &online_state,
        StartAzureDeviceLoginRequest {
            tenant_id: "contoso".to_string(),
            client_id: "client-1".to_string(),
            scope: None,
            authority_url_override: Some("https://evil.attacker.example".to_string()),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(ssrf_err, CairnError::PolicyDenied(_)));
}

#[tokio::test]
async fn azure_device_code_opaque_handle_hides_secrets_and_redacts_errors() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // Local AWS/GCP detectors succeed without panicking even if local files are absent
    let _ = list_aws_profiles_impl().await.unwrap();
    let _ = detect_gcp_adc_impl().await.unwrap();

    let raw_device_code = "SUPER_SECRET_RAW_DEVICE_CODE_987654321";
    let raw_access_token =
        "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJ1c2VyMSIsImF1ZCI6ImF6dXJlIn0.MOCK_SIGNATURE_SECRET_XYZ";
    let raw_refresh_token = "0.ARoA_SUPER_SECRET_REFRESH_TOKEN_VALUE_12345";

    let poll_counter = Arc::new(AtomicUsize::new(0));
    let poll_counter_srv = Arc::clone(&poll_counter);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let polls = Arc::clone(&poll_counter_srv);
            tokio::spawn(async move {
                let Some((_method, path, headers, body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                if path.contains("/devicecode") {
                    let resp = json!({
                        "device_code": raw_device_code,
                        "user_code": "WXYZ-1234",
                        "verification_uri": "https://microsoft.com/devicelogin",
                        "expires_in": 900,
                        "interval": 5,
                        "message": "Enter code WXYZ-1234 at https://microsoft.com/devicelogin"
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if path.contains("/token") {
                    if body.contains("trigger_error_leak") {
                        let resp = json!({
                            "error": "invalid_client",
                            "error_description": format!(
                                "Bearer {raw_access_token} failed with client_secret=AZURE_SUPER_SECRET_42 and sig=COSMOS_SIG_99"
                            )
                        });
                        write_http_response(&mut sock, 401, "application/json", &resp.to_string())
                            .await;
                        return;
                    }
                    assert!(body.contains(raw_device_code));
                    if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                        let resp = json!({
                            "error": "authorization_pending",
                            "error_description": "User has not completed sign-in yet."
                        });
                        write_http_response(&mut sock, 400, "application/json", &resp.to_string())
                            .await;
                    } else {
                        let resp = json!({
                            "access_token": raw_access_token,
                            "refresh_token": raw_refresh_token,
                            "expires_in": 3600,
                            "token_type": "Bearer",
                            "scope": "https://management.azure.com/.default"
                        });
                        write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                            .await;
                    }
                } else if path.contains("/providers/Microsoft.DocumentDB/databaseAccounts") {
                    assert!(headers.contains(&format!("Authorization: Bearer {raw_access_token}")));
                    let resp = json!({
                        "value": [{
                            "name": "contoso-cosmos",
                            "location": "eastus",
                            "properties": {
                                "documentEndpoint": "https://contoso-cosmos.documents.azure.com:443/",
                                "provisioningState": "Succeeded"
                            }
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else {
                    write_http_response(&mut sock, 200, "application/json", r#"{"value":[]}"#)
                        .await;
                }
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{port}");
    let profile_id = Uuid::new_v4();

    // 1. Start device login -> response must contain opaque deviceCodeHandle, NEVER raw device_code
    let challenge = start_azure_device_login_impl(
        &state,
        StartAzureDeviceLoginRequest {
            tenant_id: "tenant-abc".to_string(),
            client_id: "client-xyz".to_string(),
            scope: Some("https://management.azure.com/.default".to_string()),
            authority_url_override: Some(base_url.clone()),
        },
    )
    .await
    .unwrap();
    let challenge_json = serde_json::to_string(&challenge).unwrap();
    assert!(challenge_json.contains("deviceCodeHandle"));
    assert!(challenge_json.contains("WXYZ-1234"));
    assert!(!challenge_json.contains(raw_device_code));

    // 2. First poll returns "pending"
    let pending = poll_azure_device_login_impl(
        &state,
        PollAzureDeviceLoginRequest {
            device_code_handle: challenge.device_code_handle,
            tenant_id: "tenant-abc".to_string(),
            client_id: "client-xyz".to_string(),
            profile_id: Some(profile_id),
            scope: None,
            authority_url_override: Some(base_url.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(pending.status, "pending");
    assert!(pending.session_token_id.is_none());

    // 3. Second poll returns "issued", caches token under opaque sessionTokenId, stores refresh_token in Keychain
    let issued = poll_azure_device_login_impl(
        &state,
        PollAzureDeviceLoginRequest {
            device_code_handle: challenge.device_code_handle,
            tenant_id: "tenant-abc".to_string(),
            client_id: "client-xyz".to_string(),
            profile_id: Some(profile_id),
            scope: None,
            authority_url_override: Some(base_url.clone()),
        },
    )
    .await
    .unwrap();
    let issued_json = serde_json::to_string(&issued).unwrap();
    assert_eq!(issued.status, "issued");
    assert!(issued.saved_to_keychain);
    let session_token_id = issued.session_token_id.expect("opaque sessionTokenId");
    assert!(!issued_json.contains(raw_access_token));
    assert!(!issued_json.contains(raw_refresh_token));
    assert!(!issued_json.contains(raw_device_code));

    let stored_refresh = state
        .credentials
        .resolve_secret(profile_id, CredentialKind::AzureRefreshToken)
        .await
        .unwrap()
        .expect("refresh token stored in OS Keychain");
    assert_eq!(stored_refresh.expose(), raw_refresh_token);

    // 4. Use opaque sessionTokenId in discover_cloud_resources -> discovers Cosmos DB resource!
    let report = discover_cloud_resources_impl(
        &state,
        DiscoverCloudResourcesRequest {
            provider: CloudProvider::Azure,
            aws_profile: None,
            aws_region: None,
            aws_role_arn: None,
            aws_access_key_id: None,
            aws_secret_access_key: None,
            aws_session_token: None,
            gcp_project_id: None,
            gcp_service_account_json: None,
            azure_tenant_id: Some("tenant-abc".to_string()),
            azure_client_id: Some("client-xyz".to_string()),
            azure_subscription_id: Some("sub-001".to_string()),
            azure_client_secret: None,
            azure_session_token_id: Some(session_token_id.to_string()),
            azure_auth_mode: Some("device_code".to_string()),
            profile_id: None,
            aws_endpoints: None,
            gcp_endpoints: None,
            azure_endpoints: Some(AzureExplorerEndpoints {
                arm_endpoint: Some(base_url.clone()),
            }),
            gcp_token_uri_override: None,
            azure_authority_url_override: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(report.provider, CloudProvider::Azure);
    assert!(report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::CosmosDb && r.name == "contoso-cosmos"));

    // 5. Redactor strips leaked Bearer JWT, client_secret, and sig= from cloud command errors
    let leak_err = discover_cloud_resources_impl(
        &state,
        DiscoverCloudResourcesRequest {
            provider: CloudProvider::Azure,
            aws_profile: None,
            aws_region: None,
            aws_role_arn: None,
            aws_access_key_id: None,
            aws_secret_access_key: None,
            aws_session_token: None,
            gcp_project_id: None,
            gcp_service_account_json: None,
            azure_tenant_id: Some("tenant-abc".to_string()),
            azure_client_id: Some("trigger_error_leak".to_string()),
            azure_subscription_id: Some("sub-001".to_string()),
            azure_client_secret: Some("AZURE_SUPER_SECRET_42".to_string()),
            azure_session_token_id: None,
            azure_auth_mode: Some("client_secret".to_string()),
            profile_id: None,
            aws_endpoints: None,
            gcp_endpoints: None,
            azure_endpoints: Some(AzureExplorerEndpoints {
                arm_endpoint: Some(base_url.clone()),
            }),
            gcp_token_uri_override: None,
            azure_authority_url_override: Some(base_url),
        },
    )
    .await
    .unwrap_err();
    let err_msg = leak_err.to_string();
    assert!(
        !err_msg.contains("MOCK_SIGNATURE_SECRET_XYZ"),
        "JWT leaked: {err_msg}"
    );
    assert!(
        !err_msg.contains("AZURE_SUPER_SECRET_42"),
        "client_secret leaked: {err_msg}"
    );
    assert!(!err_msg.contains("COSMOS_SIG_99"), "sig leaked: {err_msg}");
    assert!(!Redactor::contains_bare_jwt(&err_msg));

    server.abort();
}

#[tokio::test]
async fn save_and_delete_profile_manages_all_8_new_cloud_credential_kinds_in_keychain_only() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    let pid = Uuid::new_v4();

    let new_kinds = [
        (CredentialKind::AwsAccessKeyId, "AKIA_TEST_KEY_ID"),
        (CredentialKind::AwsSecretAccessKey, "AWS_SECRET_KEY_VAL"),
        (CredentialKind::AwsSessionToken, "AWS_SESSION_TOK_VAL"),
        (
            CredentialKind::GcpServiceAccountJson,
            r#"{"type":"service_account","client_email":"a@b.iam.gserviceaccount.com"}"#,
        ),
        (CredentialKind::AzureClientSecret, "AZURE_CLIENT_SEC_VAL"),
        (CredentialKind::AzureRefreshToken, "AZURE_REFRESH_TOK_VAL"),
        (
            CredentialKind::SnowflakePrivateKeyPem,
            "-----BEGIN PRIVATE KEY-----\nMOCK\n-----END PRIVATE KEY-----",
        ),
        (CredentialKind::CosmosMasterKey, "COSMOS_MASTER_KEY_VAL"),
    ];

    let mut secrets_map = HashMap::new();
    for (k, v) in new_kinds {
        secrets_map.insert(k, v.to_string());
    }

    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: pid,
                name: "Cloud Profile".to_string(),
                engine: EngineId::Snowflake,
                environment: EnvironmentTag::Development,
                read_only: true,
                host: Some("acct.snowflakecomputing.com".to_string()),
                port: Some(443),
                database: Some("ANALYTICS".to_string()),
                username: Some("ANALYST".to_string()),
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: Some(CloudAuthConfig {
                    provider: Some(CloudProvider::Aws),
                    auth_mode: CloudAuthMode::AwsProfile,
                    snowflake_account: Some("acct".to_string()),
                    snowflake_warehouse: Some("WH_XS".to_string()),
                    ..CloudAuthConfig::default()
                }),
            },
            password: None,
            secrets: Some(secrets_map),
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    // Every new secret is stored in Keychain
    for (k, expected) in new_kinds {
        let resolved = state
            .credentials
            .resolve_secret(pid, k)
            .await
            .unwrap()
            .expect("secret must be stored in CredentialProvider");
        assert_eq!(resolved.expose(), expected);
    }

    // Stored SQLite profile JSON contains cloud_auth metadata and ZERO secrets
    let saved = state.store.profiles().get(pid).unwrap().unwrap();
    let saved_json = serde_json::to_string(&saved).unwrap();
    assert!(saved_json.contains("WH_XS"));
    for (_, secret_val) in new_kinds {
        assert!(!saved_json.contains(secret_val));
    }

    // Deleting profile purges all 8 new Keychain slots
    assert!(delete_profile_impl(&state, pid).await.unwrap());
    for (k, _) in new_kinds {
        assert!(state
            .credentials
            .resolve_secret(pid, k)
            .await
            .unwrap()
            .is_none());
    }
}

// ===========================================================================
// 2. All 6 New Engines End-to-End via Tauri Command `_impl` Entrypoints
// ===========================================================================

#[tokio::test]
async fn duckdb_http_tauri_ipc_e2e_connect_query_introspect_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((_method, _path, _headers, body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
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
                } else {
                    write_http_response(
                        &mut sock,
                        200,
                        "application/json",
                        r#"[{"id":1,"name":"duck_row"},{"id":2,"name":"duck_row_2"}]"#,
                    )
                    .await;
                }
            });
        }
    });

    let endpoint = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::DuckDb(ConnectDuckdbRequest {
            endpoint_url: Some(endpoint.clone()),
            auth_token: Some("duck-tok".to_string()),
            read_only: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::DuckDb);

    let conn = connect_duckdb_impl(
        &state,
        ConnectDuckdbRequest {
            endpoint_url: Some(endpoint),
            auth_token: Some("duck-tok".to_string()),
            read_only: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::DuckDb);
    assert!(conn.health.ok);

    let schema = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert_eq!(schema.namespaces[0].tables[0].name, "events");

    let res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, name FROM events".to_string(),
            confirmed_dangerous: None,
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.result.total_rows, 2);
    let sid = res.result.session_id.unwrap();
    let ipc = fetch_arrow_page_impl(&state, sid, 0, 10).await.unwrap();
    assert_eq!(read_ipc_row_count(&ipc), 2);

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn snowflake_tauri_ipc_e2e_connect_query_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((_method, _path, headers, body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                assert!(headers.contains("Authorization: Bearer sf-pat-token"));
                let req_json: Value = serde_json::from_str(&body).unwrap_or_default();
                let stmt = req_json["statement"].as_str().unwrap_or("");
                let resp = if stmt.contains("CURRENT_VERSION") {
                    json!({
                        "statementHandle": "h-ver",
                        "resultSetMetaData": {
                            "numRows": 1,
                            "rowType": [{"name": "VER", "type": "text", "nullable": false}],
                            "partitionInfo": [{"rowCount": 1}]
                        },
                        "data": [["8.42.0"]]
                    })
                } else {
                    json!({
                        "statementHandle": "h-sel",
                        "resultSetMetaData": {
                            "numRows": 2,
                            "rowType": [
                                {"name": "ID", "type": "fixed", "scale": 0, "nullable": false},
                                {"name": "CITY", "type": "text", "nullable": true}
                            ],
                            "partitionInfo": [{"rowCount": 2}]
                        },
                        "data": [["10", "Tokyo"], ["20", "Seattle"]]
                    })
                };
                write_http_response(&mut sock, 200, "application/json", &resp.to_string()).await;
            });
        }
    });

    let endpoint = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::Snowflake(ConnectSnowflakeRequest {
            account: "org-acct".to_string(),
            warehouse: Some("COMPUTE_WH".to_string()),
            database: Some("ANALYTICS".to_string()),
            auth_token: Some("sf-pat-token".to_string()),
            endpoint_url: Some(endpoint.clone()),
            read_only: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::Snowflake);

    let conn = connect_snowflake_impl(
        &state,
        ConnectSnowflakeRequest {
            account: "org-acct".to_string(),
            warehouse: Some("COMPUTE_WH".to_string()),
            database: Some("ANALYTICS".to_string()),
            auth_token: Some("sf-pat-token".to_string()),
            endpoint_url: Some(endpoint),
            read_only: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::Snowflake);

    let res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT ID, CITY FROM LOCATIONS".to_string(),
            confirmed_dangerous: None,
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.result.total_rows, 2);
    let ipc = fetch_arrow_page_impl(&state, res.result.session_id.unwrap(), 0, 10)
        .await
        .unwrap();
    assert_eq!(read_ipc_row_count(&ipc), 2);

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn athena_tauri_ipc_e2e_connect_query_introspect_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((_method, _path, headers, _body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                let target = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("x-amz-target")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                let resp = match target.as_str() {
                    "AmazonAthena.ListDatabases" => json!({
                        "DatabaseList": [{"Name": "analytics"}]
                    }),
                    "AmazonAthena.ListTableMetadata" => json!({
                        "TableMetadataList": [{
                            "Name": "clicks",
                            "TableType": "EXTERNAL_TABLE",
                            "Columns": [{"Name": "event_id", "Type": "bigint"}]
                        }]
                    }),
                    "AmazonAthena.StartQueryExecution" => json!({
                        "QueryExecutionId": "qid-1"
                    }),
                    "AmazonAthena.GetQueryExecution" => json!({
                        "QueryExecution": {
                            "QueryExecutionId": "qid-1",
                            "Status": { "State": "SUCCEEDED" }
                        }
                    }),
                    "AmazonAthena.GetQueryResults" => json!({
                        "ResultSet": {
                            "ResultSetMetadata": {
                                "ColumnInfo": [{"Name": "event_id", "Type": "bigint", "Nullable": "NOT_NULL"}]
                            },
                            "Rows": [
                                {"Data": [{"VarCharValue": "event_id"}]},
                                {"Data": [{"VarCharValue": "501"}]}
                            ]
                        }
                    }),
                    _ => json!({}),
                };
                write_http_response(
                    &mut sock,
                    200,
                    "application/x-amz-json-1.1",
                    &resp.to_string(),
                )
                .await;
            });
        }
    });

    let endpoint = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::Athena(ConnectAthenaRequest {
            region: "us-east-1".to_string(),
            workgroup: Some("primary".to_string()),
            database: Some("analytics".to_string()),
            access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
            secret_access_key: Some("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string()),
            endpoint_url: Some(endpoint.clone()),
            read_only: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::Athena);

    let conn = connect_athena_impl(
        &state,
        ConnectAthenaRequest {
            region: "us-east-1".to_string(),
            workgroup: Some("primary".to_string()),
            database: Some("analytics".to_string()),
            access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
            secret_access_key: Some("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string()),
            endpoint_url: Some(endpoint),
            read_only: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::Athena);

    let schema = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert_eq!(schema.namespaces[0].tables[0].name, "clicks");

    let res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT event_id FROM clicks".to_string(),
            confirmed_dangerous: None,
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.result.total_rows, 1);

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn oracle_ords_tauri_ipc_e2e_connect_query_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((_method, path, headers, body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                assert_eq!(path, "/ords/hr/_/sql");
                assert!(headers.contains("Authorization: Basic "));
                let resp = if body.contains("FROM DUAL") {
                    json!({
                        "items": [{
                            "statementId": 1,
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [{"columnName": "OK", "jsonColumnName": "ok", "columnTypeName": "NUMBER", "precision": 1, "scale": 0}],
                                "items": [{"ok": 1}]
                            }
                        }]
                    })
                } else if body.contains("V$VERSION") {
                    json!({
                        "items": [{
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [{"columnName": "BANNER", "jsonColumnName": "banner", "columnTypeName": "VARCHAR2"}],
                                "items": [{"banner": "Oracle Database 23ai"}]
                            }
                        }]
                    })
                } else {
                    json!({
                        "items": [{
                            "statementId": 1,
                            "errorCode": 0,
                            "resultSet": {
                                "metadata": [
                                    {"columnName": "EMP_ID", "jsonColumnName": "emp_id", "columnTypeName": "NUMBER", "precision": 10, "scale": 0},
                                    {"columnName": "NAME", "jsonColumnName": "name", "columnTypeName": "VARCHAR2"}
                                ],
                                "items": [{"emp_id": 7, "name": "Ada"}]
                            }
                        }]
                    })
                };
                write_http_response(&mut sock, 200, "application/json", &resp.to_string()).await;
            });
        }
    });

    let endpoint = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::Oracle(ConnectOracleRequest {
            endpoint_url: endpoint.clone(),
            schema: Some("hr".to_string()),
            auth_mode: Some("basic".to_string()),
            username: Some("hr_user".to_string()),
            password: Some("hr_pass".to_string()),
            read_only: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::Oracle);

    let conn = connect_oracle_impl(
        &state,
        ConnectOracleRequest {
            endpoint_url: endpoint,
            schema: Some("hr".to_string()),
            auth_mode: Some("basic".to_string()),
            username: Some("hr_user".to_string()),
            password: Some("hr_pass".to_string()),
            read_only: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::Oracle);

    let res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT EMP_ID, NAME FROM EMPLOYEES".to_string(),
            confirmed_dangerous: None,
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.result.total_rows, 1);

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn cosmosdb_tauri_ipc_e2e_connect_find_insert_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    let master_key_b64 =
        base64::engine::general_purpose::STANDARD.encode(b"cairn-cosmos-test-key-32bytes!!!");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((method, path, headers, _body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                assert!(headers.contains("type%3Dmaster") || headers.contains("type=master"));
                if method == "GET" && path == "/dbs" {
                    let resp = json!({"Databases": [{"id": "shopdb"}]});
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if method == "GET" && path == "/dbs/shopdb/colls" {
                    let resp = json!({
                        "DocumentCollections": [{
                            "id": "orders",
                            "partitionKey": {"paths": ["/tenantId"]}
                        }]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if method == "GET" && path == "/dbs/shopdb/colls/orders" {
                    let resp = json!({
                        "id": "orders",
                        "partitionKey": {"paths": ["/tenantId"]}
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if method == "POST"
                    && path == "/dbs/shopdb/colls/orders/docs"
                    && headers
                        .to_ascii_lowercase()
                        .contains("x-ms-documentdb-isquery: true")
                {
                    let resp = json!({
                        "Documents": [
                            {"id": "ord-1", "tenantId": "t1", "total": 42},
                            {"id": "ord-2", "tenantId": "t1", "total": 99}
                        ]
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if method == "POST" && path == "/dbs/shopdb/colls/orders/docs" {
                    let resp = json!({"id": "ord-3", "tenantId": "t1"});
                    write_http_response(&mut sock, 201, "application/json", &resp.to_string())
                        .await;
                } else {
                    write_http_response(&mut sock, 200, "application/json", "{}").await;
                }
            });
        }
    });

    let endpoint = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::CosmosDb(ConnectCosmosdbRequest {
            endpoint_url: endpoint.clone(),
            database: "shopdb".to_string(),
            auth_mode: Some("master_key".to_string()),
            master_key: Some(master_key_b64.clone()),
            read_only: Some(false),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::CosmosDb);

    let conn = connect_cosmosdb_impl(
        &state,
        ConnectCosmosdbRequest {
            endpoint_url: endpoint,
            database: "shopdb".to_string(),
            auth_mode: Some("master_key".to_string()),
            master_key: Some(master_key_b64),
            read_only: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::CosmosDb);

    let colls = list_collections_impl(&state, conn.connection_id, Some("shopdb".to_string()))
        .await
        .unwrap();
    assert_eq!(colls.len(), 1);
    assert_eq!(colls[0].name, "orders");

    let find_meta = execute_document_find_impl(
        &state,
        ExecuteDocumentFindRequest {
            connection_id: conn.connection_id,
            database: "shopdb".to_string(),
            collection: "orders".to_string(),
            filter_json: "{}".to_string(),
            projection_json: None,
            sort_json: None,
            limit: Some(10),
            max_time_ms: None,
            confirmed_dangerous: None,
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(find_meta.total_items, 2);
    let ndjson_bytes = fetch_ndjson_page_impl(&state, find_meta.session_id, 0, 10)
        .await
        .unwrap();
    let ndjson_text = String::from_utf8(ndjson_bytes).unwrap();
    assert!(ndjson_text.contains("ord-1"));
    assert!(ndjson_text.contains("ord-2"));

    let inserted = insert_document_impl(
        &state,
        conn.connection_id,
        "shopdb".to_string(),
        "orders".to_string(),
        r#"{"id":"ord-3","tenantId":"t1","total":15}"#.to_string(),
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(inserted.inserted_id, "ord-3");

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn firestore_emulator_tauri_ipc_e2e_connect_find_insert_test_and_disconnect() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some((method, path, _headers, _body)) = read_http_request(&mut sock).await
                else {
                    return;
                };
                if path.contains(":listCollectionIds") {
                    let resp = json!({"collectionIds": ["users", "orders"]});
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if path.contains(":runQuery") {
                    let resp = json!([
                        {
                            "document": {
                                "name": "projects/demo-local/databases/(default)/documents/users/u1",
                                "fields": {
                                    "name": {"stringValue": "Alice"},
                                    "age": {"integerValue": "31"}
                                }
                            }
                        }
                    ]);
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else if method == "POST" && path.contains("/documents/users") {
                    let resp = json!({
                        "name": "projects/demo-local/databases/(default)/documents/users/u2",
                        "fields": {"name": {"stringValue": "Bob"}}
                    });
                    write_http_response(&mut sock, 200, "application/json", &resp.to_string())
                        .await;
                } else {
                    write_http_response(&mut sock, 200, "application/json", "{}").await;
                }
            });
        }
    });

    let emulator_url = format!("http://127.0.0.1:{port}");
    let tc = test_connection_impl(
        &state,
        TestConnectionRequest::Firestore(ConnectFirestoreRequest {
            project_id: "demo-local".to_string(),
            database_id: Some("(default)".to_string()),
            emulator_url: Some(emulator_url.clone()),
            read_only: Some(false),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(tc.ok);
    assert_eq!(tc.engine, EngineId::Firestore);

    let conn = connect_firestore_impl(
        &state,
        ConnectFirestoreRequest {
            project_id: "demo-local".to_string(),
            database_id: Some("(default)".to_string()),
            emulator_url: Some(emulator_url),
            read_only: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::Firestore);

    let colls = list_collections_impl(&state, conn.connection_id, Some("(default)".to_string()))
        .await
        .unwrap();
    assert_eq!(colls.len(), 2);

    let find_meta = execute_document_find_impl(
        &state,
        ExecuteDocumentFindRequest {
            connection_id: conn.connection_id,
            database: "(default)".to_string(),
            collection: "users".to_string(),
            filter_json: "{}".to_string(),
            projection_json: None,
            sort_json: None,
            limit: Some(10),
            max_time_ms: None,
            confirmed_dangerous: None,
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(find_meta.total_items, 1);
    let ndjson_bytes = fetch_ndjson_page_impl(&state, find_meta.session_id, 0, 10)
        .await
        .unwrap();
    let ndjson_text = String::from_utf8(ndjson_bytes).unwrap();
    assert!(ndjson_text.contains("Alice"));

    let inserted = insert_document_impl(
        &state,
        conn.connection_id,
        "(default)".to_string(),
        "users".to_string(),
        r#"{"_id":"u2","name":"Bob"}"#.to_string(),
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(inserted.inserted_id, "u2");

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    server.abort();
}
