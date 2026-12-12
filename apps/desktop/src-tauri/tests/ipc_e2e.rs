#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

use arrow_array::{Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use async_trait::async_trait;
use cairn_core::{
    all_credential_kinds, CairnError, CairnResult, CollectionMeta, ConnectionConfig,
    CredentialKind, DataSourceDriver, DocumentDriver, DocumentExecutionOutcome, DocumentQuerySpec,
    EngineId, EnvironmentTag, ExecutionContext, ExecutionIntent, ExportFormat, HealthStatus,
    KvValueType, NdjsonPageWriter, Paradigm, PolicyDecision, PreExecutionPolicy,
};
use cairn_desktop_lib::commands::{
    clear_query_history_impl, close_result_session_impl, connect_redis_impl,
    connect_spanner_sidecar_impl, connect_sqlite_impl, delete_document_impl, delete_kv_keys_impl,
    delete_profile_impl, disconnect_source_impl, execute_document_aggregate_impl,
    execute_document_find_impl, execute_kv_command_impl, execute_sql_impl, explain_sql_impl,
    export_ndjson_session_impl, export_result_session_impl, fetch_arrow_page_impl,
    fetch_ndjson_page_impl, format_sql_command_impl, get_app_settings_impl, get_cached_schema_impl,
    get_effective_security_policy_impl, get_kv_value_impl, get_table_ddl_impl,
    inject_uri_credentials, insert_document_impl, introspect_schema_impl, introspect_sqlite_impl,
    invalidate_schema_cache_impl, list_document_databases_impl, list_known_hosts_impl,
    list_profiles_impl, list_query_history_impl, percent_encode_userinfo, ping_connection_impl,
    remove_known_host_impl, replace_document_impl, resolve_spanner_sidecar_binary,
    resolve_spanner_sidecar_binary_from_dirs, save_profile_impl, scan_kv_keys_impl,
    set_connection_read_only_impl, set_kv_value_impl, trust_known_host_impl,
    update_app_settings_impl, update_kv_ttl_impl, ConnectRedisRequest,
    ConnectSpannerSidecarRequest, ConnectSqliteRequest, ExecuteDocumentAggregateRequest,
    ExecuteDocumentFindRequest, ExecuteKvCommandRequest, ExecuteSqlRequest, SaveProfileRequest,
};
use cairn_desktop_lib::state::{ActiveConnection, AppState};
use cairn_drivers_nosql::RedisTopologyConfig;
use cairn_store::AppSettings;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn tauri_ipc_service_sqlite_e2e_binary_arrow_and_cleanup() {
    let dir = tempdir().unwrap();
    let spill_dir = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_dir.clone()).unwrap();

    // 1. Connect to in-memory SQLite
    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();
    assert!(conn.health.ok);

    // 2. Seed data via multi-statement SQL script
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE events (id INTEGER PRIMARY KEY, label TEXT NOT NULL); \
                  INSERT INTO events(id, label) VALUES (1, 'alpha'), (2, 'beta'), (3, 'gamma');"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    // 3. Introspect schema
    let schema = introspect_sqlite_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert_eq!(schema.namespaces[0].tables.len(), 1);
    assert_eq!(schema.namespaces[0].tables[0].name, "events");

    // 4. Execute SELECT -> creates 0600 Arrow spill session
    let exec_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, label FROM events ORDER BY id ASC".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(exec_res.result.is_result_set);
    assert_eq!(exec_res.result.total_rows, 3);
    let session_id = exec_res.result.session_id.unwrap();

    let spill_path = {
        let sessions = state.result_sessions.read().await;
        sessions.get(&session_id).unwrap().file_path.clone()
    };
    assert!(spill_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&spill_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 5. Fetch Binary IPC Arrow slice (offset 1, limit 2 -> beta, gamma)
    let arrow_bytes = fetch_arrow_page_impl(&state, session_id, 1, 2)
        .await
        .unwrap();
    let reader = StreamReader::try_new(Cursor::new(arrow_bytes), None).unwrap();
    let mut labels = Vec::new();
    let mut ids = Vec::new();
    for batch_res in reader {
        let batch = batch_res.unwrap();
        let id_col = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let lbl_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            ids.push(id_col.value(i));
            labels.push(lbl_col.value(i).to_string());
        }
    }
    assert_eq!(ids, vec![2, 3]);
    assert_eq!(labels, vec!["beta", "gamma"]);

    // 6. Close session -> RAII Drop removes 0600 spill file immediately
    close_result_session_impl(&state, session_id).await.unwrap();
    assert!(!spill_path.exists());

    // 7. Disconnect cleanly
    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_service_enforces_production_confirmation_and_read_only() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().to_path_buf()).unwrap();

    // Production Read-Only connection blocks writes via PreExecutionPolicy
    let prod_ro = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();

    let ro_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: prod_ro.connection_id,
            sql: "CREATE TABLE forbidden (id INT)".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // Production Read-Write requires confirmation for DDL/writes
    let prod_rw = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Production),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    let confirm_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: prod_rw.connection_id,
            sql: "CREATE TABLE prod_items (id INT)".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(confirm_err, CairnError::ConfirmationRequired(_)));

    // Explicit confirmation allows it
    let ok = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: prod_rw.connection_id,
            sql: "CREATE TABLE prod_items (id INT)".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await;
    assert!(ok.is_ok());
}

#[tokio::test]
async fn tauri_ipc_isolates_credentials_from_profile_store_and_caches_schema() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().to_path_buf()).unwrap();
    let profile_id = uuid::Uuid::new_v4();

    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id,
                name: "Prod PG".to_string(),
                engine: EngineId::Postgres,
                environment: EnvironmentTag::Production,
                read_only: true,
                host: Some("pg.internal".to_string()),
                port: Some(5432),
                database: Some("app".to_string()),
                username: Some("readonly_user".to_string()),
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: None,
            },
            password: Some("vault-only-secret".to_string()),
            secrets: None,
        },
    )
    .await
    .unwrap();

    // Password must live exclusively in CredentialProvider
    let profiles = list_profiles_impl(&state).unwrap();
    assert_eq!(profiles.len(), 1);
    let stored_pw = state
        .credentials
        .resolve_secret(profile_id, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored_pw.expose(), "vault-only-secret");

    // Connecting SQLite under profile_id populates schema cache on introspect
    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: Some(profile_id),
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE cached_tbl (id INTEGER PRIMARY KEY, label TEXT)".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    let _ = introspect_sqlite_impl(&state, conn.connection_id)
        .await
        .unwrap();
    let cached = get_cached_schema_impl(&state, profile_id).unwrap().unwrap();
    assert_eq!(cached.namespaces[0].tables[0].name, "cached_tbl");

    // Deleting profile removes secret and invalidates schema cache
    assert!(delete_profile_impl(&state, profile_id).await.unwrap());
    assert!(state
        .credentials
        .resolve_secret(profile_id, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_none());
    assert!(get_cached_schema_impl(&state, profile_id)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn tauri_ipc_app_settings_and_effective_security_policy() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().to_path_buf()).unwrap();

    let initial = get_app_settings_impl(&state).unwrap();
    assert!(!initial.air_gapped);
    assert_eq!(initial.default_page_size, 200);

    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: true,
            default_page_size: 500,
            theme: "light".to_string(),
        },
    )
    .unwrap();

    let updated = get_app_settings_impl(&state).unwrap();
    assert!(updated.air_gapped);
    assert_eq!(updated.default_page_size, 500);
    assert_eq!(updated.theme, "light");

    let policy = get_effective_security_policy_impl(&state).unwrap();
    assert!(policy.air_gapped);
    assert!(!policy.updater_enabled);
    assert!(policy.require_signed_version);
    assert!(!policy.telemetry_enabled);
}

#[test]
fn tauri_ipc_uri_credential_injection_and_rfc3986_encoding() {
    // Unreserved RFC 3986 characters remain untouched; reserved/special bytes are uppercase %XX.
    assert_eq!(percent_encode_userinfo("Az09-._~"), "Az09-._~");
    assert_eq!(
        percent_encode_userinfo("p@ss:word/1?a#b+ "),
        "p%40ss%3Aword%2F1%3Fa%23b%2B%20"
    );

    // MongoDB URI without credentials gets profile username + encoded password
    assert_eq!(
        inject_uri_credentials(
            "mongodb://db.internal:27017/app?tls=true",
            Some("svc@corp"),
            Some("p@ss:1/2")
        ),
        "mongodb://svc%40corp:p%40ss%3A1%2F2@db.internal:27017/app?tls=true"
    );

    // MongoDB URI with existing username@host preserves username and injects password
    assert_eq!(
        inject_uri_credentials(
            "mongodb+srv://alice@cluster0.example.net/prod",
            Some("ignored"),
            Some("s3cr#t")
        ),
        "mongodb+srv://alice:s3cr%23t@cluster0.example.net/prod"
    );

    // Existing non-empty password in authority is never overwritten
    assert_eq!(
        inject_uri_credentials(
            "mongodb://alice:inline@db.internal:27017/app",
            Some("bob"),
            Some("vault-pw")
        ),
        "mongodb://alice:inline@db.internal:27017/app"
    );

    // Redis URI without username supports `:encoded_password@host`
    assert_eq!(
        inject_uri_credentials("redis://127.0.0.1:6379/0", None, Some("r3d!s@pw")),
        "redis://:r3d%21s%40pw@127.0.0.1:6379/0"
    );

    // Rediss URI with username encodes both user and password
    assert_eq!(
        inject_uri_credentials(
            "rediss://cache.internal:6379",
            Some("acl_user"),
            Some("a:b@c")
        ),
        "rediss://acl_user:a%3Ab%40c@cache.internal:6379"
    );
}

#[tokio::test]
async fn tauri_ipc_spanner_sidecar_resolution_and_connect() {
    let dir = tempdir().unwrap();
    let spill_dir = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_dir).unwrap();

    // JSON request omitting `binaryPath` must deserialize cleanly to `None`.
    let parsed_req: ConnectSpannerSidecarRequest = serde_json::from_str(
        r#"{
            "projectId": "demo-proj",
            "instanceId": "demo-inst",
            "databaseId": "demo-db",
            "dialect": "google_sql",
            "readOnly": true,
            "staleReadSecs": 15,
            "emulatorHost": "mock://local"
        }"#,
    )
    .unwrap();
    assert!(parsed_req.binary_path.is_none());

    // Explicit binary path override always takes precedence in dev/test builds.
    assert_eq!(
        resolve_spanner_sidecar_binary(Some("  /custom/bin/cairn-plugin-spanner  ")).unwrap(),
        std::path::PathBuf::from("/custom/bin/cairn-plugin-spanner")
    );

    // Deterministic 4-tier priority resolution check
    let sandbox = dir.path().join("bin_sandbox");
    let parent_dir = sandbox.join("target");
    let exe_dir = parent_dir.join("deps");
    let binaries_dir = sandbox.join("binaries");
    std::fs::create_dir_all(&exe_dir).unwrap();
    std::fs::create_dir_all(&binaries_dir).unwrap();

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let plain_name = format!("cairn-plugin-spanner{exe_suffix}");
    let tripled_name = format!("cairn-plugin-spanner-custom-target{exe_suffix}");

    // Empty dirs -> NotFound
    let missing =
        resolve_spanner_sidecar_binary_from_dirs(None, Some(&exe_dir), &binaries_dir).unwrap_err();
    assert!(matches!(missing, CairnError::NotFound(_)));

    // Tier 4: staged binaries directory
    let tier4 = binaries_dir.join(&tripled_name);
    std::fs::write(&tier4, b"stub").unwrap();
    assert_eq!(
        resolve_spanner_sidecar_binary_from_dirs(None, Some(&exe_dir), &binaries_dir).unwrap(),
        tier4
    );

    // Tier 3: parent target directory
    let tier3 = parent_dir.join(&plain_name);
    std::fs::write(&tier3, b"stub").unwrap();
    assert_eq!(
        resolve_spanner_sidecar_binary_from_dirs(None, Some(&exe_dir), &binaries_dir).unwrap(),
        tier3
    );

    // Tier 2: sibling beside current_exe with target triple
    let tier2 = exe_dir.join(&tripled_name);
    std::fs::write(&tier2, b"stub").unwrap();
    assert_eq!(
        resolve_spanner_sidecar_binary_from_dirs(None, Some(&exe_dir), &binaries_dir).unwrap(),
        tier2
    );

    // Tier 1: sibling beside current_exe without suffix
    let tier1 = exe_dir.join(&plain_name);
    std::fs::write(&tier1, b"stub").unwrap();
    assert_eq!(
        resolve_spanner_sidecar_binary_from_dirs(None, Some(&exe_dir), &binaries_dir).unwrap(),
        tier1
    );

    // Explicit non-existent path fails cleanly with CairnError::NotFound
    let err = connect_spanner_sidecar_impl(
        &state,
        ConnectSpannerSidecarRequest {
            profile_id: None,
            binary_path: Some(
                dir.path()
                    .join("does-not-exist-spanner")
                    .to_string_lossy()
                    .into_owned(),
            ),
            expected_sha256: None,
            project_id: "demo-proj".to_string(),
            instance_id: "demo-inst".to_string(),
            database_id: "demo-db".to_string(),
            dialect: Some("google_sql".to_string()),
            environment: Some(EnvironmentTag::Development),
            read_only: Some(true),
            stale_read_secs: Some(15),
            emulator_host: Some("mock://local".to_string()),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CairnError::NotFound(_)));

    // Auto-resolve staged/built Spanner sidecar and verify end-to-end IPC connect -> introspect -> query
    let resolved_bin =
        resolve_spanner_sidecar_binary(None).expect("staged spanner sidecar binary must resolve");
    assert!(resolved_bin.is_file());

    let conn = connect_spanner_sidecar_impl(&state, parsed_req)
        .await
        .unwrap();
    assert_eq!(conn.engine, EngineId::CloudSpanner);
    assert!(conn.health.ok);

    let schema = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert_eq!(schema.namespaces[0].tables.len(), 2);

    let exec = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT SingerId, FirstName, LastName FROM Singers".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(exec.result.is_result_set);
    assert_eq!(exec.result.total_rows, 3);
    let session_id = exec.result.session_id.unwrap();
    let arrow_bytes = fetch_arrow_page_impl(&state, session_id, 0, 10)
        .await
        .unwrap();
    assert!(!arrow_bytes.is_empty());
    close_result_session_impl(&state, session_id).await.unwrap();
    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

async fn spawn_mock_resp2_server(recorded_cmds: Arc<Mutex<Vec<Vec<String>>>>) -> u16 {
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
                        "AUTH" | "CLIENT" => "+OK\r\n".to_string(),
                        "PING" => "+PONG\r\n".to_string(),
                        "SCAN" => "*2\r\n$1\r\n0\r\n*2\r\n$12\r\napp:user:100\r\n$13\r\napp:cfg:flags\r\n".to_string(),
                        "TYPE" => match args.get(1).map(String::as_str) {
                            Some("app:user:100") => "+hash\r\n".to_string(),
                            _ => "+string\r\n".to_string(),
                        },
                        "TTL" => ":120\r\n".to_string(),
                        "GET" => "$13\r\n{\"dark\":true}\r\n".to_string(),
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
async fn tauri_ipc_kv_saved_profile_auth_scan_get_and_execute() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().to_path_buf()).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let port = spawn_mock_resp2_server(Arc::clone(&recorded)).await;

    let profile_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id,
                name: "Prod Valkey".to_string(),
                engine: EngineId::Valkey,
                environment: EnvironmentTag::Production,
                read_only: true,
                host: Some(format!("redis://127.0.0.1:{port}/")),
                port: Some(port),
                database: Some("standalone".to_string()),
                username: Some("cairn_acl".to_string()),
                file_path: None,
                tls_enabled: false,
                ssh_enabled: false,
                extra_options_json: None,
            },
            password: Some("p@ss:valkey/1".to_string()),
            secrets: None,
        },
    )
    .await
    .unwrap();

    // Connect without inline password in URL -> resolves saved profile username & password
    let conn = connect_redis_impl(
        &state,
        ConnectRedisRequest {
            profile_id: Some(profile_id),
            engine: Some(EngineId::Valkey),
            topology: RedisTopologyConfig::Standalone {
                url: format!("redis://127.0.0.1:{port}/"),
            },
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(conn.engine, EngineId::Valkey);
    assert!(conn.health.ok);

    // 1. SCAN keys and build virtual prefix tree
    let scan = scan_kv_keys_impl(
        &state,
        conn.connection_id,
        0,
        Some("app:*".to_string()),
        50,
        Some(":".to_string()),
    )
    .await
    .unwrap();
    assert_eq!(scan.page.next_cursor, 0);
    assert_eq!(scan.page.keys.len(), 2);
    assert_eq!(scan.tree.len(), 1);
    assert_eq!(scan.tree[0].segment, "app");

    // 2. Inspect key value
    let val = get_kv_value_impl(&state, conn.connection_id, "app:user:100".to_string())
        .await
        .unwrap();
    assert_eq!(val.value_type, KvValueType::Hash);
    assert_eq!(val.ttl_seconds, Some(120));
    assert!(val.payload_json.contains("alice"));

    // 3. Execute safe CLI command
    let pong = execute_kv_command_impl(
        &state,
        ExecuteKvCommandRequest {
            connection_id: conn.connection_id,
            command: vec!["PING".to_string()],
            confirmed_dangerous: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(pong.reply_text, "PONG");

    // 4. Read-only blocks write CLI command
    let err = execute_kv_command_impl(
        &state,
        ExecuteKvCommandRequest {
            connection_id: conn.connection_id,
            command: vec!["SET".to_string(), "k".to_string(), "v".to_string()],
            confirmed_dangerous: Some(true),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CairnError::ReadOnlyViolation(_)));

    // Verify AUTH received the decoded saved-profile credentials
    {
        let cmds = recorded.lock().unwrap();
        assert!(
            cmds.iter().any(|c| {
                c.first().map(|s| s.to_ascii_uppercase()) == Some("AUTH".to_string())
                    && c.iter().any(|arg| arg == "cairn_acl")
                    && c.iter().any(|arg| arg == "p@ss:valkey/1")
            }),
            "expected AUTH with saved profile credentials, saw: {cmds:?}"
        );
    }

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_saved_profile_percent_encoded_userinfo_is_not_double_encoded() {
    // Regression test: when frontend sessionStore.ts pre-encodes a special-character username
    // (e.g. `cairn@corp` -> `cairn%40corp`) into the URI before backend Keychain password injection,
    // `inject_uri_credentials` must preserve existing percent-encoded userinfo rather than
    // double-encoding `%40` into `%2540`.
    assert_eq!(
        inject_uri_credentials(
            "mongodb://alice%40corp@db.internal:27017/app",
            Some("alice@corp"),
            Some("p@ss")
        ),
        "mongodb://alice%40corp:p%40ss@db.internal:27017/app"
    );

    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().to_path_buf()).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let port = spawn_mock_resp2_server(Arc::clone(&recorded)).await;

    let profile_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id,
                name: "ACL Email User".to_string(),
                engine: EngineId::Valkey,
                environment: EnvironmentTag::Development,
                read_only: true,
                host: Some(format!("redis://127.0.0.1:{port}/")),
                port: Some(port),
                database: Some("standalone".to_string()),
                username: Some("cairn@corp".to_string()),
                file_path: None,
                tls_enabled: false,
                ssh_enabled: false,
                extra_options_json: None,
            },
            password: Some("s3cr@t".to_string()),
            secrets: None,
        },
    )
    .await
    .unwrap();

    // Exact URL shape produced by `sessionStore.ts` `injectUriCredentials` when password is in Keychain
    let conn = connect_redis_impl(
        &state,
        ConnectRedisRequest {
            profile_id: Some(profile_id),
            engine: Some(EngineId::Valkey),
            topology: RedisTopologyConfig::Standalone {
                url: format!("redis://cairn%40corp@127.0.0.1:{port}/"),
            },
            environment: Some(EnvironmentTag::Development),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();

    {
        let cmds = recorded.lock().unwrap();
        assert!(
            cmds.iter().any(|c| {
                c.first().map(|s| s.to_ascii_uppercase()) == Some("AUTH".to_string())
                    && c.iter().any(|arg| arg == "cairn@corp")
                    && c.iter().any(|arg| arg == "s3cr@t")
            }),
            "expected AUTH with decoded username `cairn@corp`, saw: {cmds:?}"
        );
    }

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_multi_statement_results_rollback_and_disconnect_spill_cleanup() {
    let dir = tempdir().unwrap();
    let spill_dir = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_dir).unwrap();

    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    // Seed table + return TWO distinct result sets in a single multi-statement script
    let exec = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT); \
                  INSERT INTO items(id, label) VALUES (1, 'one'), (2, 'two'); \
                  SELECT id FROM items ORDER BY id ASC; \
                  SELECT label FROM items ORDER BY id DESC;"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(exec.results.len(), 4);
    assert!(!exec.results[0].is_result_set);
    assert_eq!(exec.results[1].rows_affected, Some(2));
    assert!(exec.results[2].is_result_set);
    assert!(exec.results[3].is_result_set);

    let first_sid = exec.results[2].result_id.unwrap();
    let second_sid = exec.results[3].result_id.unwrap();
    assert_ne!(first_sid, second_sid);
    assert_eq!(exec.result.session_id, Some(second_sid));

    let (first_path, second_path) = {
        let sessions = state.result_sessions.read().await;
        (
            sessions.get(&first_sid).unwrap().file_path.clone(),
            sessions.get(&second_sid).unwrap().file_path.clone(),
        )
    };
    assert!(first_path.exists());
    assert!(second_path.exists());

    // Both result sets are independently readable
    assert!(!fetch_arrow_page_impl(&state, first_sid, 0, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(!fetch_arrow_page_impl(&state, second_sid, 0, 10)
        .await
        .unwrap()
        .is_empty());

    // Mid-script error MUST roll back and remove partial spill sessions created earlier in that script
    let before_sessions = state.result_sessions.read().await.len();
    let err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id FROM items; SELECT * FROM nonexistent_table_boom;".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CairnError::Protocol(_)));
    assert_eq!(state.result_sessions.read().await.len(), before_sessions);

    // Disconnecting MUST automatically drop and delete ALL spill files owned by that connection
    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(!first_path.exists());
    assert!(!second_path.exists());
    assert!(state.result_sessions.read().await.is_empty());
}

#[tokio::test]
async fn tauri_ipc_format_explain_ddl_ping_ro_toggle_export_history_and_known_hosts() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    let profile_id = uuid::Uuid::new_v4();

    // 1. SQL formatter command
    let formatted =
        format_sql_command_impl("select id, name from users where id = 1", Some("postgres"));
    assert!(formatted.formatted.contains("SELECT"));
    assert!(formatted.formatted.contains("FROM"));

    // 2. Connect SQLite + seed table
    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: Some(profile_id),
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE accounts (id INTEGER PRIMARY KEY, owner TEXT, formula TEXT); \
                  INSERT INTO accounts VALUES (1, 'Alice', '=SUM(A1:A2)'), (2, 'Bob', 'clean');"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    // 3. Ping, DDL, EXPLAIN, schema cache invalidation
    let health = ping_connection_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(health.ok);

    let ddl = get_table_ddl_impl(&state, conn.connection_id, None, "accounts".to_string())
        .await
        .unwrap();
    assert!(ddl.ddl.to_ascii_uppercase().contains("CREATE TABLE"));

    let explain = explain_sql_impl(
        &state,
        conn.connection_id,
        "SELECT * FROM accounts WHERE id = 1".to_string(),
        Some(false),
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert!(explain.result.is_result_set);

    let _ = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(get_cached_schema_impl(&state, profile_id)
        .unwrap()
        .is_some());
    invalidate_schema_cache_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(get_cached_schema_impl(&state, profile_id)
        .unwrap()
        .is_none());

    // 4. Full-dataset streaming export (CSV with formula guard, SQL with MySQL quoting)
    let select_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, owner, formula FROM accounts ORDER BY id".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    let sid = select_res.result.session_id.unwrap();

    let csv_guarded =
        export_result_session_impl(&state, sid, ExportFormat::Csv, None, None, Some(true))
            .await
            .unwrap();
    assert_eq!(csv_guarded.rows_exported, 2);
    assert!(csv_guarded.content.contains("'=SUM(A1:A2)"));

    let sql_exp = export_result_session_impl(
        &state,
        sid,
        ExportFormat::Sql,
        Some("accounts".to_string()),
        Some("mysql".to_string()),
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(sql_exp.rows_exported, 2);
    assert!(sql_exp.content.contains("INSERT INTO `accounts`"));

    // 5. Runtime read-only toggle blocks subsequent writes at both policy and engine layers
    let ro_resp = set_connection_read_only_impl(&state, conn.connection_id, true)
        .await
        .unwrap();
    assert!(ro_resp.read_only);
    let ro_write_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "INSERT INTO accounts VALUES (3, 'Blocked', 'x')".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(ro_write_err, CairnError::ReadOnlyViolation(_)));

    // 6. Query history list/search/clear
    let hist_all = list_query_history_impl(&state, Some(profile_id), None, Some(50))
        .await
        .unwrap();
    assert!(!hist_all.is_empty());
    let hist_filtered = list_query_history_impl(
        &state,
        Some(profile_id),
        Some("accounts".to_string()),
        Some(50),
    )
    .await
    .unwrap();
    assert!(!hist_filtered.is_empty());
    clear_query_history_impl(&state, Some(profile_id))
        .await
        .unwrap();
    assert!(
        list_query_history_impl(&state, Some(profile_id), None, Some(50))
            .await
            .unwrap()
            .is_empty()
    );

    // 7. SSH known_hosts management IPC
    let pinned = trust_known_host_impl(
        &state,
        "bastion.prod.internal".to_string(),
        Some(2222),
        Some("ssh-ed25519".to_string()),
        "SHA256:TESTFINGERPRINT123".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(pinned.host_port, "bastion.prod.internal:2222");
    assert_eq!(list_known_hosts_impl(&state).await.unwrap().len(), 1);
    assert!(
        remove_known_host_impl(&state, "bastion.prod.internal".to_string(), Some(2222),)
            .await
            .unwrap()
    );
    assert!(list_known_hosts_impl(&state).await.unwrap().is_empty());

    // 8. Save profile with extra_options_json + all 6 CredentialKind slots, then delete cleans ALL 6
    let mut secrets = HashMap::new();
    for &kind in all_credential_kinds() {
        secrets.insert(kind, format!("secret-for-{kind:?}"));
    }
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id,
                name: "Full Multi-Secret Profile".to_string(),
                engine: EngineId::Postgres,
                environment: EnvironmentTag::Staging,
                read_only: false,
                host: Some("pg.staging".to_string()),
                port: Some(5432),
                database: Some("app".to_string()),
                username: Some("svc".to_string()),
                file_path: None,
                tls_enabled: true,
                ssh_enabled: true,
                extra_options_json: Some(r#"{"sshHost":"bastion.staging"}"#.to_string()),
            },
            password: None,
            secrets: Some(secrets),
        },
    )
    .await
    .unwrap();

    let profiles = list_profiles_impl(&state).unwrap();
    assert_eq!(
        profiles[0].extra_options_json.as_deref(),
        Some(r#"{"sshHost":"bastion.staging"}"#)
    );
    for &kind in all_credential_kinds() {
        assert!(state
            .credentials
            .resolve_secret(profile_id, kind)
            .await
            .unwrap()
            .is_some());
    }

    assert!(delete_profile_impl(&state, profile_id).await.unwrap());
    for &kind in all_credential_kinds() {
        assert!(
            state
                .credentials
                .resolve_secret(profile_id, kind)
                .await
                .unwrap()
                .is_none(),
            "delete_profile must remove Keychain slot {kind:?}"
        );
    }

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

struct MockDocumentDriver {
    spill_dir: std::path::PathBuf,
}

#[async_trait]
impl DataSourceDriver for MockDocumentDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::MongoDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        &[Paradigm::Document]
    }

    async fn ping(&self, _ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        Ok(HealthStatus {
            ok: true,
            latency_ms: 1,
            server_version: Some("MongoDB Mock".to_string()),
            detail: None,
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        Ok(())
    }

    fn document(&self) -> Option<&dyn DocumentDriver> {
        Some(self)
    }
}

#[async_trait]
impl DocumentDriver for MockDocumentDriver {
    async fn list_collections(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        Ok(vec![CollectionMeta {
            database: "shop".to_string(),
            name: "orders".to_string(),
            estimated_document_count: Some(2),
        }])
    }

    async fn execute_find(
        &self,
        _ctx: &ExecutionContext,
        _spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let mut w = NdjsonPageWriter::create(&self.spill_dir)?;
        w.push_json_line(r#"{"_id":{"$oid":"65f1a2b3c4d5e6f708190001"},"total":100}"#)?;
        w.push_json_line(r#"{"_id":{"$oid":"65f1a2b3c4d5e6f708190002"},"total":250}"#)?;
        Ok(DocumentExecutionOutcome {
            handle: w.finish()?,
            elapsed_ms: 2,
        })
    }

    async fn cancel_operation(&self, _request_id: uuid::Uuid) -> CairnResult<()> {
        Ok(())
    }

    async fn list_databases(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        Ok(vec!["admin".to_string(), "shop".to_string()])
    }

    async fn execute_aggregate(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _pipeline_json: &str,
        _max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let mut w = NdjsonPageWriter::create(&self.spill_dir)?;
        w.push_json_line(r#"{"_id":"sum","total":350}"#)?;
        Ok(DocumentExecutionOutcome {
            handle: w.finish()?,
            elapsed_ms: 3,
        })
    }

    async fn insert_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _document_json: &str,
    ) -> CairnResult<String> {
        Ok("65f1a2b3c4d5e6f708199999".to_string())
    }

    async fn replace_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _filter_json: &str,
        _replacement_json: &str,
    ) -> CairnResult<u64> {
        Ok(1)
    }

    async fn delete_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _filter_json: &str,
    ) -> CairnResult<u64> {
        Ok(1)
    }
}

#[tokio::test]
async fn tauri_ipc_document_policy_audit_crud_aggregate_export_and_disconnect_cleanup() {
    let dir = tempdir().unwrap();
    let spill_dir = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_dir.clone()).unwrap();

    let prod_rw_id = uuid::Uuid::new_v4();
    let prod_ro_id = uuid::Uuid::new_v4();
    let profile_id = uuid::Uuid::new_v4();
    {
        let mut conns = state.connections.write().await;
        conns.insert(
            prod_rw_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Production,
                read_only: false,
                driver: Arc::new(MockDocumentDriver {
                    spill_dir: spill_dir.clone(),
                }),
            },
        );
        conns.insert(
            prod_ro_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Production,
                read_only: true,
                driver: Arc::new(MockDocumentDriver { spill_dir }),
            },
        );
    }

    // 1. list_document_databases
    let dbs = list_document_databases_impl(&state, prod_ro_id)
        .await
        .unwrap();
    assert_eq!(dbs, vec!["admin", "shop"]);

    // 2. Read-Only blocks $out aggregation pipeline and audits Denied
    let out_err = execute_document_aggregate_impl(
        &state,
        ExecuteDocumentAggregateRequest {
            connection_id: prod_ro_id,
            database: "shop".to_string(),
            collection: "orders".to_string(),
            pipeline_json: r#"[{"$match":{}},{"$out":"archive"}]"#.to_string(),
            max_time_ms: Some(1000),
            confirmed_dangerous: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(out_err, CairnError::ReadOnlyViolation(_)));

    // 3. Read-Only allows safe read-only Find + Aggregate and exports NDJSON session
    let find_meta = execute_document_find_impl(
        &state,
        ExecuteDocumentFindRequest {
            connection_id: prod_ro_id,
            database: "shop".to_string(),
            collection: "orders".to_string(),
            filter_json: "{}".to_string(),
            projection_json: None,
            sort_json: None,
            limit: Some(10),
            max_time_ms: Some(1000),
            confirmed_dangerous: None,
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(find_meta.total_items, 2);
    assert!(!fetch_ndjson_page_impl(&state, find_meta.session_id, 0, 10)
        .await
        .unwrap()
        .is_empty());

    let ndjson_export =
        export_ndjson_session_impl(&state, find_meta.session_id, ExportFormat::Json)
            .await
            .unwrap();
    assert_eq!(ndjson_export.rows_exported, 2);
    assert!(ndjson_export.content.contains("65f1a2b3c4d5e6f708190001"));

    let agg_meta = execute_document_aggregate_impl(
        &state,
        ExecuteDocumentAggregateRequest {
            connection_id: prod_ro_id,
            database: "shop".to_string(),
            collection: "orders".to_string(),
            pipeline_json: r#"[{"$group":{"_id":"sum"}}]"#.to_string(),
            max_time_ms: Some(1000),
            confirmed_dangerous: None,
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(agg_meta.total_items, 1);

    // 4. Production RW CRUD requires confirmation, succeeds when confirmed
    let ins_confirm = insert_document_impl(
        &state,
        prod_rw_id,
        "shop".to_string(),
        "orders".to_string(),
        r#"{"item":"book"}"#.to_string(),
        Some(false),
    )
    .await
    .unwrap_err();
    assert!(matches!(ins_confirm, CairnError::ConfirmationRequired(_)));

    let ins_ok = insert_document_impl(
        &state,
        prod_rw_id,
        "shop".to_string(),
        "orders".to_string(),
        r#"{"item":"book"}"#.to_string(),
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(ins_ok.inserted_id, "65f1a2b3c4d5e6f708199999");

    let rep_ok = replace_document_impl(
        &state,
        prod_rw_id,
        "shop".to_string(),
        "orders".to_string(),
        r#"{"_id":"1"}"#.to_string(),
        r#"{"_id":"1","v":2}"#.to_string(),
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(rep_ok.modified_count, 1);

    let del_ok = delete_document_impl(
        &state,
        prod_rw_id,
        "shop".to_string(),
        "orders".to_string(),
        r#"{"_id":"1"}"#.to_string(),
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(del_ok.deleted_count, 1);

    // 5. Disconnect drops owned NDJSON spill files immediately
    let data_path = {
        let sessions = state.ndjson_sessions.read().await;
        sessions
            .get(&find_meta.session_id)
            .unwrap()
            .data_path
            .clone()
    };
    assert!(data_path.exists());
    disconnect_source_impl(&state, prod_ro_id).await.unwrap();
    assert!(!data_path.exists());

    // 6. All document ops (Denied + ConfirmationRequired + Succeeded) were audited
    let history = list_query_history_impl(&state, Some(profile_id), None, Some(50))
        .await
        .unwrap();
    assert!(history.iter().any(|h| h.status == "denied"));
    assert!(history.iter().any(|h| h.status == "confirmation_required"));
    assert!(history.iter().any(|h| h.status == "succeeded"));
}

struct DenyAllKvPolicy;

#[async_trait]
impl PreExecutionPolicy for DenyAllKvPolicy {
    async fn evaluate(&self, _intent: &ExecutionIntent) -> CairnResult<PolicyDecision> {
        Ok(PolicyDecision::Deny {
            reason: "blocked by custom DI policy".to_string(),
        })
    }
}

#[tokio::test]
async fn tauri_ipc_kv_routes_through_di_policy_and_audits_mutations() {
    let dir = tempdir().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let port = spawn_mock_resp2_server(Arc::clone(&recorded)).await;

    // 1. Custom DI PreExecutionPolicy MUST intercept execute_kv_command_impl & set/ttl/delete
    let store = cairn_store::Store::open_in_memory().unwrap();
    let audit = Arc::new(cairn_store::StoreAuditSink::new(store.clone()));
    let mut custom_state = AppState::new(
        store,
        dir.path().join("spill-di"),
        Arc::new(cairn_core::MemoryCredentialProvider::new()),
        Arc::new(DenyAllKvPolicy),
        audit,
    );
    custom_state.enterprise_policy_path = Some(dir.path().join("absent.json"));

    let conn = connect_redis_impl(
        &custom_state,
        ConnectRedisRequest {
            profile_id: None,
            engine: Some(EngineId::Valkey),
            topology: RedisTopologyConfig::Standalone {
                url: format!("redis://127.0.0.1:{port}/"),
            },
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    let denied = execute_kv_command_impl(
        &custom_state,
        ExecuteKvCommandRequest {
            connection_id: conn.connection_id,
            command: vec!["PING".to_string()],
            confirmed_dangerous: Some(true),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(denied, CairnError::PolicyDenied(_)));

    let set_denied = set_kv_value_impl(
        &custom_state,
        conn.connection_id,
        "k1".to_string(),
        KvValueType::String,
        r#""v1""#.to_string(),
        Some(60),
        Some(true),
    )
    .await
    .unwrap_err();
    assert!(matches!(set_denied, CairnError::PolicyDenied(_)));

    let ttl_denied = update_kv_ttl_impl(
        &custom_state,
        conn.connection_id,
        "k1".to_string(),
        Some(60),
        Some(true),
    )
    .await
    .unwrap_err();
    assert!(matches!(ttl_denied, CairnError::PolicyDenied(_)));

    let del_denied = delete_kv_keys_impl(
        &custom_state,
        conn.connection_id,
        vec!["k1".to_string()],
        Some(true),
    )
    .await
    .unwrap_err();
    assert!(matches!(del_denied, CairnError::PolicyDenied(_)));

    // Denied KV commands were audited in StoreAuditSink
    let audited = list_query_history_impl(&custom_state, None, None, Some(20))
        .await
        .unwrap();
    assert!(audited.len() >= 4);
    assert!(audited.iter().all(|e| e.status == "denied"));

    disconnect_source_impl(&custom_state, conn.connection_id)
        .await
        .unwrap();
}
