#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

use arrow_array::{Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use async_trait::async_trait;
use cairn_core::{
    all_credential_kinds, AiQuerySafety, AiTaskKind, CairnError, CairnResult, CollectionMeta,
    ConnectionConfig, CredentialKind, DataSourceDriver, DocumentDriver, DocumentExecutionOutcome,
    DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext, ExecutionIntent, ExportFormat,
    HealthStatus, ImportFormat, KeyValueDriver, KvCommandOutcome, KvKeySummary, KvScanPage,
    KvTopology, KvValueEntry, KvValueType, NdjsonPageWriter, Paradigm, ParamBindValue, ParamStyle,
    PolicyDecision, PreExecutionPolicy, ServerMetricItem, ServerMetricsSnapshot,
    ServerProcessEntry,
};
use cairn_desktop_lib::ai_commands::{
    ai_assist_impl, get_ai_config_impl, save_ai_config_impl, test_ai_connection_impl,
    AiAssistRequest, SaveAiConfigRequest,
};
use cairn_desktop_lib::commands::{
    build_ddl_sql_impl, bundled_spanner_target_triples, clear_query_history_impl,
    close_result_session_impl, compute_column_stats_impl, connect_redis_impl,
    connect_spanner_sidecar_impl, connect_sqlite_impl, delete_document_impl, delete_kv_keys_impl,
    delete_profile_impl, delete_query_snippet_impl, diff_table_schemas_impl,
    disconnect_source_impl, execute_document_aggregate_impl, execute_document_find_impl,
    execute_kv_command_impl, execute_sql_impl, explain_sql_impl, explain_sql_structured_impl,
    export_ndjson_session_impl, export_ndjson_to_path_impl, export_profiles_json_impl,
    export_result_session_impl, export_result_to_path_impl, extract_sql_params_impl,
    fetch_arrow_page_impl, fetch_ndjson_page_impl, format_sql_command_impl, get_app_settings_impl,
    get_cached_schema_impl, get_effective_security_policy_impl, get_kv_value_impl,
    get_server_metrics_impl, get_statement_at_cursor_impl, get_table_ddl_impl, get_table_info_impl,
    import_data_to_table_impl, import_documents_impl, import_profiles_json_impl,
    inject_uri_credentials, insert_document_impl, introspect_schema_impl, introspect_sqlite_impl,
    invalidate_schema_cache_impl, kill_server_process_impl, list_collections_impl,
    list_databases_impl, list_document_databases_impl, list_known_hosts_impl, list_profiles_impl,
    list_query_history_impl, list_saved_queries_impl, list_saved_query_folders_impl,
    list_server_processes_impl, percent_encode_userinfo, ping_connection_impl,
    preview_import_content_impl, remove_known_host_impl, replace_document_impl,
    resolve_spanner_sidecar_binary, resolve_spanner_sidecar_binary_from_dirs, save_profile_impl,
    save_query_snippet_impl, scan_kv_keys_impl, set_connection_read_only_impl, set_kv_value_impl,
    split_qualified_table_name, switch_database_impl, test_connection_impl, trust_known_host_impl,
    update_app_settings_impl, update_kv_ttl_impl, ConnectRedisRequest,
    ConnectSpannerSidecarRequest, ConnectSqliteRequest, ExecuteDocumentAggregateRequest,
    ExecuteDocumentFindRequest, ExecuteKvCommandRequest, ExecuteSqlRequest, SaveProfileRequest,
    TestConnectionRequest,
};
use cairn_desktop_lib::demo::{
    connect_demo_sqlite_impl, get_sqlite_path_hints_impl, normalize_sqlite_path,
    ConnectDemoSqliteRequest, DEMO_DB_FILENAME,
};
use cairn_desktop_lib::state::{ActiveConnection, AppState};
use cairn_drivers_nosql::RedisTopologyConfig;
use cairn_store::{AppSettings, SavedQuery};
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
            params: None,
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
            params: None,
        },
    )
    .await
    .unwrap();
    assert!(exec_res.result.is_result_set);
    assert_eq!(exec_res.result.total_rows, 3);
    let session_id = exec_res.result.session_id.unwrap();

    let spill_path = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&session_id)
            .unwrap()
            .primary_file_path()
            .unwrap()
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
            params: None,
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
            params: None,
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
            params: None,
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
                cloud_auth: None,
            },
            password: Some("vault-only-secret".to_string()),
            secrets: None,
            clear_secrets: None,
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

    // Connecting SQLite under a dedicated RW SQLite profile populates schema cache on introspect
    // (the saved Production Read-Only Postgres profile above cannot be downgraded to RW).
    let sqlite_profile_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: sqlite_profile_id,
                name: "Dev SQLite".to_string(),
                engine: EngineId::Sqlite,
                environment: EnvironmentTag::Development,
                read_only: false,
                host: None,
                port: None,
                database: None,
                username: None,
                file_path: Some(":memory:".to_string()),
                tls_enabled: false,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: None,
            },
            password: None,
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: Some(sqlite_profile_id),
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
            params: None,
        },
    )
    .await
    .unwrap();

    let _ = introspect_sqlite_impl(&state, conn.connection_id)
        .await
        .unwrap();
    let cached = get_cached_schema_impl(&state, sqlite_profile_id)
        .unwrap()
        .unwrap();
    assert_eq!(cached.namespaces[0].tables[0].name, "cached_tbl");

    // Deleting profiles removes secrets and invalidates schema cache
    assert!(delete_profile_impl(&state, profile_id).await.unwrap());
    assert!(state
        .credentials
        .resolve_secret(profile_id, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_none());
    assert!(delete_profile_impl(&state, sqlite_profile_id)
        .await
        .unwrap());
    assert!(get_cached_schema_impl(&state, sqlite_profile_id)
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
            locale: "en".to_string(),
            auto_check_updates: false,
            update_channel: "beta".to_string(),
            update_feed_url: Some("https://cairn.example.workers.dev/".to_string()),
            skipped_update_version: Some("0.2.0".to_string()),
            ..AppSettings::default()
        },
    )
    .unwrap();

    let updated = get_app_settings_impl(&state).unwrap();
    assert!(updated.air_gapped);
    assert_eq!(updated.default_page_size, 500);
    assert_eq!(updated.theme, "light");
    assert!(!updated.auto_check_updates);
    assert_eq!(updated.update_channel, "beta");
    assert_eq!(
        updated.update_feed_url.as_deref(),
        Some("https://cairn.example.workers.dev")
    );
    assert_eq!(updated.skipped_update_version.as_deref(), Some("0.2.0"));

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
    let host_triple = bundled_spanner_target_triples()[0];
    let tripled_name = format!("cairn-plugin-spanner-{host_triple}{exe_suffix}");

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
            access_token: None,
            read_timestamp_rfc3339: None,
            cloud_auth: None,
            gcp_service_account_json: None,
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
    let albums = schema.namespaces[0]
        .tables
        .iter()
        .find(|t| t.name == "Albums")
        .expect("Albums table");
    assert_eq!(albums.parent_table.as_deref(), Some("Singers"));

    let spanner_plan = explain_sql_structured_impl(
        &state,
        conn.connection_id,
        "SELECT SingerId, FirstName FROM Singers".to_string(),
        Some(false),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(spanner_plan.engine, EngineId::CloudSpanner);
    assert!(!spanner_plan.root_nodes.is_empty());

    let spanner_explain_arrow = explain_sql_impl(
        &state,
        conn.connection_id,
        "SELECT SingerId, FirstName FROM Singers".to_string(),
        Some(false),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(spanner_explain_arrow.result.is_result_set);
    assert!(spanner_explain_arrow.result.total_rows >= 1);

    let exec = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT SingerId, FirstName, LastName FROM Singers".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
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
                cloud_auth: None,
            },
            password: Some("p@ss:valkey/1".to_string()),
            secrets: None,
            clear_secrets: None,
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
            connect_timeout_ms: None,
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
        None,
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
                cloud_auth: None,
            },
            password: Some("s3cr@t".to_string()),
            secrets: None,
            clear_secrets: None,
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
            connect_timeout_ms: None,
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
            params: None,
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
            sessions
                .get(&first_sid)
                .unwrap()
                .primary_file_path()
                .unwrap(),
            sessions
                .get(&second_sid)
                .unwrap()
                .primary_file_path()
                .unwrap(),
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
            params: None,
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
            params: None,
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
            params: None,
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
            params: None,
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
                cloud_auth: None,
            },
            password: None,
            secrets: Some(secrets),
            clear_secrets: None,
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

    let ndjson_export = export_ndjson_session_impl(
        &state,
        find_meta.session_id,
        ExportFormat::Json,
        None,
        None,
        None,
    )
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
            connect_timeout_ms: None,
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

#[tokio::test]
async fn tauri_ipc_clear_secrets_disk_export_and_explain_guards() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    let profile_id = uuid::Uuid::new_v4();

    // 1. Save multiple secret slots, then clear only SshPassword via clear_secrets
    let mut secrets = HashMap::new();
    secrets.insert(CredentialKind::DatabasePassword, "db-secret".to_string());
    secrets.insert(CredentialKind::SshPassword, "ssh-secret".to_string());
    secrets.insert(CredentialKind::CloudCredential, "gcp-token".to_string());

    let profile = ConnectionConfig {
        profile_id,
        name: "Clear Secrets Test".to_string(),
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
        extra_options_json: None,
        cloud_auth: None,
    };

    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: profile.clone(),
            password: None,
            secrets: Some(secrets),
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile,
            password: None,
            secrets: None,
            clear_secrets: Some(vec![CredentialKind::SshPassword]),
        },
    )
    .await
    .unwrap();

    assert!(state
        .credentials
        .resolve_secret(profile_id, CredentialKind::SshPassword)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        state
            .credentials
            .resolve_secret(profile_id, CredentialKind::DatabasePassword)
            .await
            .unwrap()
            .unwrap()
            .expose(),
        "db-secret"
    );
    assert_eq!(
        state
            .credentials
            .resolve_secret(profile_id, CredentialKind::CloudCredential)
            .await
            .unwrap()
            .unwrap()
            .expose(),
        "gcp-token"
    );

    // 2. Streaming export to disk + CSV formula guard + traversal rejection + zero .tmp residue
    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: Some(profile_id),
            environment: Some(EnvironmentTag::Production),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE ledger (id INTEGER PRIMARY KEY, note TEXT); \
                  INSERT INTO ledger VALUES (1, '=CMD()'), (2, 'normal');"
                .to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    let sel = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, note FROM ledger ORDER BY id".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let sid = sel.result.session_id.unwrap();

    let export_dir = dir.path().join("exports");
    let trav_err = export_result_to_path_impl(
        &state,
        sid,
        ExportFormat::Csv,
        &export_dir,
        "../escape.csv".to_string(),
        None,
        None,
        Some(true),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(trav_err, CairnError::InvalidInput(_)));

    let file_res = export_result_to_path_impl(
        &state,
        sid,
        ExportFormat::Csv,
        &export_dir,
        "ledger.csv".to_string(),
        None,
        None,
        Some(true),
        None,
    )
    .await
    .unwrap();
    assert_eq!(file_res.rows_exported, 2);
    assert!(file_res.bytes_written > 0);
    let exported_text = std::fs::read_to_string(&file_res.path).unwrap();
    assert!(exported_text.contains("'=CMD()"));
    assert!(exported_text.contains("normal"));
    let remaining_entries: Vec<_> = std::fs::read_dir(&export_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(remaining_entries, vec!["ledger.csv".to_string()]);

    // 3. EXPLAIN strips leading EXPLAIN (no EXPLAIN EXPLAIN); SQLite EXPLAIN QUERY PLAN is read-only
    let already_explain = explain_sql_impl(
        &state,
        conn.connection_id,
        "EXPLAIN QUERY PLAN SELECT * FROM ledger".to_string(),
        Some(false),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(already_explain.result.is_result_set);

    let prod_sqlite_analyze_ok = explain_sql_impl(
        &state,
        conn.connection_id,
        "SELECT * FROM ledger".to_string(),
        Some(true),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(prod_sqlite_analyze_ok.result.is_result_set);

    // 4. Verify camelCase JSON deserialization of new Round-2 request fields
    let mongo_req: cairn_desktop_lib::commands::ConnectMongodbRequest = serde_json::from_str(
        r#"{"connectionUri":"mongodb://localhost:27017","defaultDatabase":"app","tlsEnabled":true}"#,
    )
    .unwrap();
    assert!(mongo_req.tls_enabled);

    let spanner_req: ConnectSpannerSidecarRequest = serde_json::from_str(
        r#"{
            "projectId":"p","instanceId":"i","databaseId":"d",
            "accessToken":"ya29.tok","readTimestampRfc3339":"2026-12-12T00:00:00Z"
        }"#,
    )
    .unwrap();
    assert_eq!(spanner_req.access_token.as_deref(), Some("ya29.tok"));
    assert_eq!(
        spanner_req.read_timestamp_rfc3339.as_deref(),
        Some("2026-12-12T00:00:00Z")
    );

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_round2_saved_queries_params_sqli_explain_and_10k_column_stats() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // 1. Saved Queries / Snippets CRUD + folder/tag/search/profile filtering
    let profile_id = uuid::Uuid::new_v4();
    let snippet_a = save_query_snippet_impl(
        &state,
        SavedQuery {
            id: uuid::Uuid::new_v4(),
            title: "Active Users By Min ID".to_string(),
            description: Some("Parameterized diagnostics snippet".to_string()),
            folder: Some("Diagnostics".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: Some(profile_id),
            paradigm: Paradigm::Relational,
            query_text: "SELECT id, name FROM users WHERE id >= :min_id AND name = {{target_name}}"
                .to_string(),
            tags: vec!["users".to_string(), "ops".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
    )
    .await
    .unwrap();
    assert!(snippet_a.created_at_ms > 0);

    let snippet_b = save_query_snippet_impl(
        &state,
        SavedQuery {
            id: uuid::Uuid::new_v4(),
            title: "Redis Memory Check".to_string(),
            description: None,
            folder: Some("Cache".to_string()),
            engine: Some(EngineId::Valkey),
            profile_id: None,
            paradigm: Paradigm::KeyValue,
            query_text: "INFO memory".to_string(),
            tags: vec!["redis".to_string()],
            params_schema_json: None,
            pinned: false,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
    )
    .await
    .unwrap();

    let folders = list_saved_query_folders_impl(&state).await.unwrap();
    assert_eq!(
        folders,
        vec!["Cache".to_string(), "Diagnostics".to_string()]
    );

    let by_folder = list_saved_queries_impl(
        &state,
        Some("Diagnostics".to_string()),
        Some("ops".to_string()),
        Some(profile_id),
        Some("Active".to_string()),
        Some(20),
    )
    .await
    .unwrap();
    assert_eq!(by_folder.len(), 1);
    assert_eq!(by_folder[0].id, snippet_a.id);

    assert!(delete_query_snippet_impl(&state, snippet_b.id)
        .await
        .unwrap());
    assert!(!delete_query_snippet_impl(&state, snippet_b.id)
        .await
        .unwrap());

    // 2. Lexer-safe SQL parameter extraction (ignoring PG ::cast, strings, and comments)
    let specs = extract_sql_params_impl(
        "SELECT id::text, ':literal_ignored' FROM {{tbl}} \
         WHERE id >= :min_id -- :comment_ignored\n \
         AND name = :user_name AND id <= :min_id",
        Some("postgres"),
    );
    assert_eq!(specs.len(), 3);
    assert_eq!(specs[0].name, "tbl");
    assert_eq!(specs[0].style, ParamStyle::Mustache);
    assert_eq!(specs[1].name, "min_id");
    assert_eq!(specs[1].style, ParamStyle::Colon);
    assert_eq!(specs[1].occurrences, 2);
    assert_eq!(specs[2].name, "user_name");

    // 3. Connect SQLite & verify parameterized execution + SQLi resistance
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
            sql: "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score REAL); \
                  INSERT INTO users VALUES (1, 'Alice', 95.5), (2, 'Bob', 80.0);"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // Attempt SQL injection via string parameter — safely escaped as literal, returns 0 rows, table intact!
    let mut sqli_params = HashMap::new();
    sqli_params.insert(
        "tbl".to_string(),
        ParamBindValue::Identifier("users".into()),
    );
    sqli_params.insert("min_id".to_string(), ParamBindValue::Int(1));
    sqli_params.insert(
        "user_name".to_string(),
        ParamBindValue::String("' OR '1'='1'; DROP TABLE users; --".to_string()),
    );
    let sqli_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, name FROM {{tbl}} WHERE id >= :min_id AND name = :user_name"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: Some(sqli_params),
        },
    )
    .await
    .unwrap();
    assert_eq!(sqli_res.result.total_rows, 0);

    // Legitimate bound query finds Alice cleanly (proving `users` was NOT dropped!)
    let mut ok_params = HashMap::new();
    ok_params.insert(
        "tbl".to_string(),
        ParamBindValue::Identifier("users".into()),
    );
    ok_params.insert("min_id".to_string(), ParamBindValue::Int(1));
    ok_params.insert(
        "user_name".to_string(),
        ParamBindValue::String("Alice".to_string()),
    );
    let ok_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, name FROM {{tbl}} WHERE id >= :min_id AND name = :user_name"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: Some(ok_params),
        },
    )
    .await
    .unwrap();
    assert_eq!(ok_res.result.total_rows, 1);

    // Missing parameter returns InvalidInput
    let missing_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT * FROM users WHERE id = :missing_param".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: Some(HashMap::new()),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(missing_err, CairnError::InvalidInput(_)));

    // 4. Structured EXPLAIN on SQLite returns parsed tree + warnings + raw plan
    let plan = explain_sql_structured_impl(
        &state,
        conn.connection_id,
        "SELECT id, name FROM users WHERE name = 'Alice'".to_string(),
        Some(false),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(plan.engine, EngineId::Sqlite);
    assert!(!plan.root_nodes.is_empty());
    assert!(plan.raw_plan.contains("SCAN"));

    // 5. O(1)-RAM Column Statistics over 10,500 rows (spans >2 Arrow 4096-row batches!)
    let big_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "WITH RECURSIVE cnt(x) AS ( \
                    SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 10500 \
                  ) \
                  SELECT \
                    CASE WHEN x % 10 = 0 THEN NULL ELSE x END AS metric, \
                    CASE WHEN x % 3 = 0 THEN 'tier_a' ELSE 'tier_b' END AS tier \
                  FROM cnt"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let big_sid = big_res.result.session_id.unwrap();
    if big_res.result.is_streaming {
        use cairn_desktop_lib::commands::get_result_session_status_impl;
        use std::time::{Duration, Instant};

        let wait_start = Instant::now();
        let mut status = get_result_session_status_impl(&state, big_sid)
            .await
            .unwrap();
        while status.is_streaming && wait_start.elapsed() < Duration::from_secs(15) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            status = get_result_session_status_impl(&state, big_sid)
                .await
                .unwrap();
        }
        assert!(
            !status.is_streaming,
            "10.5k progressive stream should complete within timeout"
        );
        assert_eq!(status.error, None);
        assert_eq!(status.total_rows, 10_500);
    } else {
        assert_eq!(big_res.result.total_rows, 10_500);
    }

    let num_stats = compute_column_stats_impl(&state, big_sid, 0, Some(5))
        .await
        .unwrap();
    assert_eq!(num_stats.column_name, "metric");
    assert_eq!(num_stats.total_rows, 10_500);
    assert_eq!(num_stats.null_count, 1_050);
    assert_eq!(num_stats.non_null_count, 9_450);
    assert_eq!(num_stats.distinct_count, 9_450);
    assert!(num_stats.distinct_is_exact);
    assert_eq!(num_stats.min_value.as_deref(), Some("1"));
    assert_eq!(num_stats.max_value.as_deref(), Some("10499"));
    assert!(num_stats.numeric_mean.is_some());
    assert!(num_stats.numeric_stddev.is_some());

    let str_stats = compute_column_stats_impl(&state, big_sid, 1, Some(5))
        .await
        .unwrap();
    assert_eq!(str_stats.column_name, "tier");
    assert_eq!(str_stats.distinct_count, 2);
    assert_eq!(str_stats.top_values[0].value, "tier_b");
    assert_eq!(str_stats.top_values[0].count, 7_000);
    assert_eq!(str_stats.top_values[1].value, "tier_a");
    assert_eq!(str_stats.top_values[1].count, 3_500);

    // 6. SQLite diagnostics: list_databases & get_server_metrics
    let dbs = list_databases_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(dbs.contains(&"main".to_string()));

    let metrics = get_server_metrics_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert_eq!(metrics.engine, EngineId::Sqlite);
    assert!(!metrics.metrics.is_empty());

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_round2_export_import_roundtrip_and_transactional_rollback() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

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

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE src_orders (id INTEGER PRIMARY KEY, customer TEXT, amount TEXT); \
                  INSERT INTO src_orders VALUES \
                    (1, 'Alice O''Neil', '120.50'), \
                    (2, 'Bob, Jr.', '45.00'), \
                    (3, 'Carol', NULL), \
                    (4, 'Dave', '99.99'), \
                    (5, 'Eve', '10.00'); \
                  CREATE TABLE dst_orders (id INTEGER PRIMARY KEY, buyer TEXT, total TEXT);"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // 1. Stream source query to disk CSV via export_result_to_path_impl
    let sel = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, customer, amount FROM src_orders ORDER BY id".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let sid = sel.result.session_id.unwrap();
    let export_dir = dir.path().join("disk_exports");
    let exported = export_result_to_path_impl(
        &state,
        sid,
        ExportFormat::Csv,
        &export_dir,
        "orders.csv".to_string(),
        None,
        None,
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert_eq!(exported.rows_exported, 5);
    let csv_content = std::fs::read_to_string(&exported.path).unwrap();

    // 2. Preview CSV content with delimiter & column type inference
    let preview = preview_import_content_impl(csv_content.clone(), None, Some(3))
        .await
        .unwrap();
    assert_eq!(preview.detected_format, ImportFormat::Csv);
    assert_eq!(preview.delimiter, Some(','));
    assert_eq!(preview.estimated_rows, 5);
    assert_eq!(preview.sample_rows.len(), 3);
    assert_eq!(preview.columns[0].name, "id");
    assert_eq!(preview.columns[0].inferred_type, "integer");

    // 3. Batch-import exported CSV into dst_orders (batch_size=2 -> 3 batches)
    let mut mapping = HashMap::new();
    mapping.insert("id".to_string(), "id".to_string());
    mapping.insert("customer".to_string(), "buyer".to_string());
    mapping.insert("amount".to_string(), "total".to_string());

    let outcome = import_data_to_table_impl(
        &state,
        conn.connection_id,
        None,
        "dst_orders".to_string(),
        csv_content,
        Some("csv".to_string()),
        mapping.clone(),
        Some(2),
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.rows_imported, 5);
    assert_eq!(outcome.batches_executed, 3);

    let check = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id, buyer, total FROM dst_orders ORDER BY id".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(check.result.total_rows, 5);

    // 4. Transactional rollback on constraint violation in batch 2 leaves 0 newly inserted rows!
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE atomic_target (id INTEGER PRIMARY KEY, label TEXT)".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    let mut atomic_map = HashMap::new();
    atomic_map.insert("id".to_string(), "id".to_string());
    atomic_map.insert("label".to_string(), "label".to_string());

    // Batch 1 inserts ids 10, 11; Batch 2 collides on PK 10 -> MUST roll back Batch 1 too!
    let colliding_json = r#"[
        {"id": 10, "label": "first"},
        {"id": 11, "label": "second"},
        {"id": 10, "label": "duplicate_boom"}
    ]"#
    .to_string();

    let rollback_err = import_data_to_table_impl(
        &state,
        conn.connection_id,
        None,
        "atomic_target".to_string(),
        colliding_json,
        Some("json".to_string()),
        atomic_map,
        Some(2),
        Some(false),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(rollback_err, CairnError::Protocol(_)),
        "expected constraint error on duplicate PK, got: {rollback_err:?}"
    );

    let after_rollback = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT id FROM atomic_target".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        after_rollback.result.total_rows, 0,
        "transactional rollback must leave 0 rows when batch 2 fails"
    );

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

struct MockRound2DocumentDriver {
    spill_dir: std::path::PathBuf,
    active_db: Mutex<String>,
    inserted_batches: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl DataSourceDriver for MockRound2DocumentDriver {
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
            server_version: Some("MongoDB 8 Mock".to_string()),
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
impl DocumentDriver for MockRound2DocumentDriver {
    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        self.list_collections_in_database(ctx, None).await
    }

    async fn list_collections_in_database(
        &self,
        _ctx: &ExecutionContext,
        database: Option<&str>,
    ) -> CairnResult<Vec<CollectionMeta>> {
        let db = database
            .map(str::to_string)
            .unwrap_or_else(|| self.active_db.lock().unwrap().clone());
        let name = if db == "analytics" {
            "events"
        } else {
            "orders"
        };
        Ok(vec![CollectionMeta {
            database: db,
            name: name.to_string(),
            estimated_document_count: Some(2),
        }])
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        *self.active_db.lock().unwrap() = database.to_string();
        Ok(())
    }

    async fn list_databases(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        Ok(vec!["shop".to_string(), "analytics".to_string()])
    }

    async fn execute_find(
        &self,
        _ctx: &ExecutionContext,
        _spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let mut w = NdjsonPageWriter::create(&self.spill_dir)?;
        w.push_json_line(r#"{"_id":"1","formula":"=HYPERLINK(\"http://evil\")"}"#)?;
        w.push_json_line(r#"{"_id":"2","formula":"safe"}"#)?;
        Ok(DocumentExecutionOutcome {
            handle: w.finish()?,
            elapsed_ms: 1,
        })
    }

    async fn cancel_operation(&self, _request_id: uuid::Uuid) -> CairnResult<()> {
        Ok(())
    }

    async fn insert_documents_batch(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        self.inserted_batches
            .lock()
            .unwrap()
            .push(documents_json.to_vec());
        Ok(documents_json.len() as u64)
    }

    async fn list_processes(
        &self,
        _ctx: &ExecutionContext,
    ) -> CairnResult<Vec<ServerProcessEntry>> {
        Ok(vec![ServerProcessEntry {
            id: "4242".to_string(),
            user: Some("svc".to_string()),
            host: Some("127.0.0.1".to_string()),
            database: Some("analytics".to_string()),
            command: Some("aggregate".to_string()),
            state: Some("active".to_string()),
            duration_ms: Some(120),
            info: Some("db.events.aggregate(...)".to_string()),
        }])
    }

    async fn kill_process(&self, _ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        Ok(process_id == "4242")
    }

    async fn server_metrics(&self, _ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        Ok(ServerMetricsSnapshot {
            engine: EngineId::MongoDb,
            summary: "MongoDB mock healthy".to_string(),
            metrics: vec![ServerMetricItem {
                key: "collections".to_string(),
                label: "Collections".to_string(),
                value: "2".to_string(),
                unit: None,
                category: "storage".to_string(),
            }],
            collected_at_ms: 1_700_000_000_000,
        })
    }
}

struct MockRound2KvDriver {
    last_cursor_token: Mutex<Option<String>>,
    selected_db: Mutex<u8>,
}

#[async_trait]
impl DataSourceDriver for MockRound2KvDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Valkey
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        &[Paradigm::KeyValue]
    }

    async fn ping(&self, _ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        Ok(HealthStatus {
            ok: true,
            latency_ms: 1,
            server_version: Some("Valkey 8 Mock".to_string()),
            detail: None,
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        Ok(())
    }

    fn key_value(&self) -> Option<&dyn KeyValueDriver> {
        Some(self)
    }
}

#[async_trait]
impl KeyValueDriver for MockRound2KvDriver {
    async fn topology_info(&self, _ctx: &ExecutionContext) -> CairnResult<KvTopology> {
        Ok(KvTopology::Standalone)
    }

    async fn scan_keys(
        &self,
        _ctx: &ExecutionContext,
        _cursor: u64,
        _pattern: Option<&str>,
        _count: u32,
    ) -> CairnResult<KvScanPage> {
        Ok(KvScanPage {
            next_cursor: 0,
            next_cursor_token: None,
            keys: Vec::new(),
        })
    }

    async fn scan_keys_with_token(
        &self,
        _ctx: &ExecutionContext,
        cursor_token: Option<&str>,
        _pattern: Option<&str>,
        _count: u32,
        _delimiter: &str,
    ) -> CairnResult<KvScanPage> {
        *self.last_cursor_token.lock().unwrap() = cursor_token.map(str::to_string);
        Ok(KvScanPage {
            next_cursor: 0,
            next_cursor_token: Some("41:99".to_string()),
            keys: vec![KvKeySummary {
                key: "cluster:slot:40".to_string(),
                value_type: Some(KvValueType::String),
                ttl_seconds: Some(60),
            }],
        })
    }

    async fn get_value(&self, _ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry> {
        Ok(KvValueEntry {
            key: key.to_string(),
            value_type: KvValueType::Hash,
            ttl_seconds: None,
            payload_json: r#"{"a":"1"}"#.to_string(),
            total_count: Some(500),
            truncated: true,
        })
    }

    async fn execute_command(
        &self,
        _ctx: &ExecutionContext,
        _command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        Ok(KvCommandOutcome {
            reply_text: "1".to_string(),
            elapsed_ms: 1,
        })
    }

    async fn select_database(&self, _ctx: &ExecutionContext, db_index: u8) -> CairnResult<()> {
        *self.selected_db.lock().unwrap() = db_index;
        Ok(())
    }

    async fn list_clients(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        Ok(vec![ServerProcessEntry {
            id: "77".to_string(),
            user: Some("default".to_string()),
            host: Some("127.0.0.1:50000".to_string()),
            database: Some("3".to_string()),
            command: Some("scan".to_string()),
            state: Some("N".to_string()),
            duration_ms: Some(1000),
            info: None,
        }])
    }

    async fn server_metrics(&self, _ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        Ok(ServerMetricsSnapshot {
            engine: EngineId::Valkey,
            summary: "Valkey mock healthy".to_string(),
            metrics: vec![ServerMetricItem {
                key: "used_memory_human".to_string(),
                label: "Used Memory".to_string(),
                value: "1.2M".to_string(),
                unit: None,
                category: "memory".to_string(),
            }],
            collected_at_ms: 1_700_000_000_000,
        })
    }
}

#[tokio::test]
async fn tauri_ipc_round2_document_and_kv_pro_commands_and_cluster_cursor() {
    let dir = tempdir().unwrap();
    let spill_dir = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_dir.clone()).unwrap();

    let doc_driver = Arc::new(MockRound2DocumentDriver {
        spill_dir,
        active_db: Mutex::new("shop".to_string()),
        inserted_batches: Mutex::new(Vec::new()),
    });
    let kv_driver = Arc::new(MockRound2KvDriver {
        last_cursor_token: Mutex::new(None),
        selected_db: Mutex::new(0),
    });

    let doc_conn_id = uuid::Uuid::new_v4();
    let kv_conn_id = uuid::Uuid::new_v4();
    let profile_id = uuid::Uuid::new_v4();
    {
        let mut conns = state.connections.write().await;
        conns.insert(
            doc_conn_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Development,
                read_only: false,
                driver: Arc::clone(&doc_driver) as Arc<dyn DataSourceDriver>,
            },
        );
        conns.insert(
            kv_conn_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Development,
                read_only: false,
                driver: Arc::clone(&kv_driver) as Arc<dyn DataSourceDriver>,
            },
        );
    }

    // 1. Document list_collections(database) & switch_database
    let analytics_colls = list_collections_impl(&state, doc_conn_id, Some("analytics".to_string()))
        .await
        .unwrap();
    assert_eq!(analytics_colls[0].database, "analytics");
    assert_eq!(analytics_colls[0].name, "events");

    let sw_doc = switch_database_impl(&state, doc_conn_id, "analytics".to_string())
        .await
        .unwrap();
    assert_eq!(sw_doc.database, "analytics");
    let after_sw = list_collections_impl(&state, doc_conn_id, None)
        .await
        .unwrap();
    assert_eq!(after_sw[0].name, "events");

    // 2. Document NDJSON export with csv_formula_guard + atomic disk export
    let find_meta = execute_document_find_impl(
        &state,
        ExecuteDocumentFindRequest {
            connection_id: doc_conn_id,
            database: "analytics".to_string(),
            collection: "events".to_string(),
            filter_json: "{}".to_string(),
            projection_json: None,
            sort_json: None,
            limit: None,
            max_time_ms: None,
            confirmed_dangerous: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    let guarded_csv = export_ndjson_session_impl(
        &state,
        find_meta.session_id,
        ExportFormat::Csv,
        None,
        None,
        Some(true),
    )
    .await
    .unwrap();
    assert_eq!(guarded_csv.rows_exported, 2);
    assert!(guarded_csv.content.contains("'=HYPERLINK"));

    let export_dir = dir.path().join("doc_exports");
    let trav_err = export_ndjson_to_path_impl(
        &state,
        find_meta.session_id,
        ExportFormat::Ndjson,
        &export_dir,
        "../bad.ndjson".to_string(),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(trav_err, CairnError::InvalidInput(_)));

    let disk_doc = export_ndjson_to_path_impl(
        &state,
        find_meta.session_id,
        ExportFormat::Csv,
        &export_dir,
        "events.csv".to_string(),
        None,
        None,
        Some(true),
        None,
    )
    .await
    .unwrap();
    assert_eq!(disk_doc.rows_exported, 2);
    assert!(std::fs::read_to_string(&disk_doc.path)
        .unwrap()
        .contains("'=HYPERLINK"));

    // 3. Batch import_documents + Document diagnostics
    let doc_import = import_documents_impl(
        &state,
        doc_conn_id,
        "analytics".to_string(),
        "events".to_string(),
        "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n".to_string(),
        Some("ndjson".to_string()),
        Some(2),
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert_eq!(doc_import.rows_imported, 3);
    assert_eq!(doc_import.batches_executed, 2);
    assert_eq!(doc_driver.inserted_batches.lock().unwrap().len(), 2);

    let doc_dbs = list_databases_impl(&state, doc_conn_id).await.unwrap();
    assert_eq!(doc_dbs, vec!["shop".to_string(), "analytics".to_string()]);
    let doc_procs = list_server_processes_impl(&state, doc_conn_id)
        .await
        .unwrap();
    assert_eq!(doc_procs[0].id, "4242");
    let doc_killed = kill_server_process_impl(&state, doc_conn_id, "4242".to_string(), Some(false))
        .await
        .unwrap();
    assert!(doc_killed.killed);
    let doc_metrics = get_server_metrics_impl(&state, doc_conn_id).await.unwrap();
    assert_eq!(doc_metrics.engine, EngineId::MongoDb);

    // 4. KV Cluster lossless string cursor_token (> JS MAX_SAFE_INTEGER) + DB switch + diagnostics
    let kv_scan = scan_kv_keys_impl(
        &state,
        kv_conn_id,
        0,
        Some("cluster:*".to_string()),
        100,
        Some(":".to_string()),
        Some("40:18446744073709551615".to_string()),
    )
    .await
    .unwrap();
    assert_eq!(
        kv_driver.last_cursor_token.lock().unwrap().as_deref(),
        Some("40:18446744073709551615")
    );
    assert_eq!(kv_scan.page.next_cursor_token.as_deref(), Some("41:99"));

    let kv_dbs = list_databases_impl(&state, kv_conn_id).await.unwrap();
    assert_eq!(kv_dbs.len(), 16);
    let sw_kv = switch_database_impl(&state, kv_conn_id, "3".to_string())
        .await
        .unwrap();
    assert_eq!(sw_kv.database, "3");
    assert_eq!(*kv_driver.selected_db.lock().unwrap(), 3);

    let kv_clients = list_server_processes_impl(&state, kv_conn_id)
        .await
        .unwrap();
    assert_eq!(kv_clients[0].id, "77");
    let kv_metrics = get_server_metrics_impl(&state, kv_conn_id).await.unwrap();
    assert_eq!(kv_metrics.engine, EngineId::Valkey);

    disconnect_source_impl(&state, doc_conn_id).await.unwrap();
    disconnect_source_impl(&state, kv_conn_id).await.unwrap();
}

#[tokio::test]
async fn tauri_ipc_round3_demo_sqlite_path_hints_strict_import_and_param_explain() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // 1. OS-aware SQLite path hints + quote stripping ("Copy as path")
    let hints = get_sqlite_path_hints_impl(&state);
    assert!(!hints.data_dir.is_empty());
    assert!(hints.demo_db_path.ends_with(DEMO_DB_FILENAME));
    assert!(hints.scratch_db_path.ends_with("cairn-scratch.sqlite"));
    assert_eq!(
        normalize_sqlite_path("  \"C:\\data\\my app.db\"  "),
        "C:\\data\\my app.db"
    );
    assert_eq!(normalize_sqlite_path("':memory:'"), ":memory:");
    assert_eq!(
        split_qualified_table_name(None, "analytics.events"),
        (Some("analytics".to_string()), "events".to_string())
    );

    // 2. First-run 1-click Demo DB creates 825-row schema + FK + VIEW + 5 Demo Showcase snippets
    let demo1 = connect_demo_sqlite_impl(&state, ConnectDemoSqliteRequest::default())
        .await
        .unwrap();
    assert_eq!(demo1.connection.engine, EngineId::Sqlite);
    assert!(!demo1.connection.read_only);
    assert_eq!(demo1.seeded_query_count, 5);
    assert!(demo1.demo_path.ends_with(DEMO_DB_FILENAME));

    let table_names: Vec<&str> = demo1
        .schema
        .namespaces
        .iter()
        .flat_map(|ns| ns.tables.iter().map(|t| t.name.as_str()))
        .collect();
    for expected in [
        "customers",
        "products",
        "orders",
        "order_items",
        "v_customer_revenue",
    ] {
        assert!(
            table_names.contains(&expected),
            "demo schema missing `{expected}`: {table_names:?}"
        );
    }
    let orders_meta = demo1
        .schema
        .namespaces
        .iter()
        .flat_map(|ns| ns.tables.iter())
        .find(|t| t.name == "orders")
        .expect("orders table");
    assert!(!orders_meta.foreign_keys.is_empty());

    let starter_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: demo1.connection.connection_id,
            sql: demo1.starter_sql.clone(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(starter_res.result.total_rows, 220);

    // 2b. Starter SQL produces an indexed plan with zero full-table-scan warnings for EXPLAIN & EXPLAIN ANALYZE
    for analyze_flag in [false, true] {
        let starter_plan = explain_sql_structured_impl(
            &state,
            demo1.connection.connection_id,
            demo1.starter_sql.clone(),
            Some(analyze_flag),
            Some(false),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(starter_plan.engine, EngineId::Sqlite);
        assert!(
            !starter_plan
                .warnings
                .iter()
                .any(|w| w.code == "FULL_TABLE_SCAN"),
            "starter SQL should use indexed search without FULL_TABLE_SCAN warning (analyze={analyze_flag}): {:?}",
            starter_plan.warnings
        );
        assert!(
            starter_plan
                .root_nodes
                .iter()
                .any(|n| n.node_type == "Index Search"
                    && n.index_name.as_deref() == Some("INTEGER PRIMARY KEY")),
            "starter SQL plan should display Index Search using INTEGER PRIMARY KEY: {:?}",
            starter_plan.root_nodes
        );
    }

    let saved = list_saved_queries_impl(
        &state,
        Some("Demo Showcase".to_string()),
        None,
        None,
        None,
        Some(20),
    )
    .await
    .unwrap();
    assert_eq!(saved.len(), 5);

    // 3. Parameterized explain_sql_structured binds :tier & :min_total cleanly on Demo DB
    let mut exp_params = HashMap::new();
    exp_params.insert(
        "tier".to_string(),
        ParamBindValue::String("enterprise".into()),
    );
    exp_params.insert("min_total".to_string(), ParamBindValue::Float(500.0));
    let param_plan = explain_sql_structured_impl(
        &state,
        demo1.connection.connection_id,
        "SELECT c.full_name, o.total_amount FROM customers c \
         JOIN orders o ON o.customer_id = c.id \
         WHERE c.tier = :tier AND o.total_amount >= :min_total"
            .to_string(),
        Some(true),
        Some(false),
        None,
        Some(exp_params),
    )
    .await
    .unwrap();
    assert_eq!(param_plan.engine, EngineId::Sqlite);
    assert!(!param_plan.analyzed);
    assert!(!param_plan.root_nodes.is_empty());

    // 4. Mutate a row, verify idempotent re-launch preserves data & does NOT duplicate snippets
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: demo1.connection.connection_id,
            sql: "DELETE FROM customers WHERE id = 80 AND NOT EXISTS \
                  (SELECT 1 FROM orders WHERE customer_id = 80); \
                  UPDATE customers SET full_name = 'Edited User' WHERE id = 1;"
                .to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    disconnect_source_impl(&state, demo1.connection.connection_id)
        .await
        .unwrap();

    let demo2 = connect_demo_sqlite_impl(&state, ConnectDemoSqliteRequest::default())
        .await
        .unwrap();
    let saved_again = list_saved_queries_impl(
        &state,
        Some("Demo Showcase".to_string()),
        None,
        None,
        None,
        Some(20),
    )
    .await
    .unwrap();
    assert_eq!(saved_again.len(), 5);
    disconnect_source_impl(&state, demo2.connection.connection_id)
        .await
        .unwrap();

    // 5. reset: true restores fresh demo state; read_only: true blocks writes
    let demo_reset = connect_demo_sqlite_impl(
        &state,
        ConnectDemoSqliteRequest {
            reset: Some(true),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();
    assert!(demo_reset.connection.read_only);
    let ro_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: demo_reset.connection.connection_id,
            sql: "UPDATE customers SET full_name = 'Blocked' WHERE id = 1".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    let restored_check = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: demo_reset.connection.connection_id,
            sql: "SELECT id FROM customers WHERE full_name = 'Edited User'".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(restored_check.result.total_rows, 0);
    disconnect_source_impl(&state, demo_reset.connection.connection_id)
        .await
        .unwrap();

    // 6. Quote-wrapped Windows "Copy as path" connects cleanly + STRICT table typed import & ns.table split
    let quoted_path = format!("\"{}\"", dir.path().join("strict_import.sqlite").display());
    let strict_conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(quoted_path),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: strict_conn.connection_id,
            sql: "CREATE TABLE strict_metrics (\
                    id INT PRIMARY KEY, \
                    score REAL, \
                    active INT, \
                    label TEXT\
                  ) STRICT"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    let mut mapping = HashMap::new();
    mapping.insert("id".to_string(), "id".to_string());
    mapping.insert("score".to_string(), "score".to_string());
    mapping.insert("active".to_string(), "active".to_string());
    mapping.insert("label".to_string(), "label".to_string());

    // Pass schema-qualified `main.strict_metrics` with namespace=None + typed INT/REAL/empty->NULL
    let strict_csv = "id,score,active,label\n1,98.5,1,alpha\n2,,0,beta\n".to_string();
    let strict_import = import_data_to_table_impl(
        &state,
        strict_conn.connection_id,
        None,
        "main.strict_metrics".to_string(),
        strict_csv,
        Some("csv".to_string()),
        mapping,
        Some(10),
        Some(false),
        None,
    )
    .await
    .unwrap();
    assert_eq!(strict_import.rows_imported, 2);

    let strict_rows = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: strict_conn.connection_id,
            sql: "SELECT id, score, active, label FROM strict_metrics ORDER BY id".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(strict_rows.result.total_rows, 2);

    disconnect_source_impl(&state, strict_conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_round4_table_info_cursor_ddl_diff_profiles_json_and_locale() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // 1. AppSettings.locale round-trip + invalid locale rejection
    let initial = get_app_settings_impl(&state).unwrap();
    assert_eq!(initial.locale, "en");
    for loc in ["ja", "zh-CN", "es", "en"] {
        update_app_settings_impl(
            &state,
            cairn_store::AppSettings {
                locale: loc.to_string(),
                ..initial.clone()
            },
        )
        .unwrap();
        assert_eq!(get_app_settings_impl(&state).unwrap().locale, loc);
    }
    assert!(update_app_settings_impl(
        &state,
        cairn_store::AppSettings {
            locale: "xx-INVALID".to_string(),
            ..initial.clone()
        },
    )
    .is_err());

    // 2. Demo DB table info + Demo Showcase snippet edit preservation on reconnect
    let demo = connect_demo_sqlite_impl(&state, ConnectDemoSqliteRequest::default())
        .await
        .unwrap();
    let info = get_table_info_impl(
        &state,
        demo.connection.connection_id,
        None,
        "orders".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(info.table_name, "orders");
    assert!(info
        .ddl
        .as_deref()
        .is_some_and(|d| d.contains("CREATE TABLE")));

    let mut snippets = list_saved_queries_impl(
        &state,
        Some("Demo Showcase".to_string()),
        None,
        None,
        None,
        Some(20),
    )
    .await
    .unwrap();
    assert_eq!(snippets.len(), 5);
    snippets[0].query_text = "SELECT 'USER_CUSTOMIZED_DEMO_SNIPPET' AS note;".to_string();
    save_query_snippet_impl(&state, snippets[0].clone())
        .await
        .unwrap();

    // Reconnect with reset=false -> preserves user edit!
    let demo_re = connect_demo_sqlite_impl(&state, ConnectDemoSqliteRequest::default())
        .await
        .unwrap();
    let snippets_after = list_saved_queries_impl(
        &state,
        Some("Demo Showcase".to_string()),
        None,
        None,
        None,
        Some(20),
    )
    .await
    .unwrap();
    assert!(snippets_after
        .iter()
        .any(|q| q.query_text.contains("USER_CUSTOMIZED_DEMO_SNIPPET")));
    disconnect_source_impl(&state, demo_re.connection.connection_id)
        .await
        .unwrap();
    disconnect_source_impl(&state, demo.connection.connection_id)
        .await
        .unwrap();

    // 3. get_statement_at_cursor splits multi-statement SQL accurately
    let multi_sql = "SELECT 1;\nSELECT * FROM orders WHERE total_amount > 100;\nSELECT 3;";
    let second_offset = multi_sql.find("orders").unwrap();
    let cursor_stmt =
        get_statement_at_cursor_impl(multi_sql, second_offset, Some("sqlite")).unwrap();
    assert_eq!(cursor_stmt.statement_index, 1);
    assert!(cursor_stmt.sql.contains("FROM orders"));

    // 4. Pure preview build_ddl_sql & diff_table_schemas
    let create_ddl = build_ddl_sql_impl(
        &cairn_core::DdlAction::CreateTable(cairn_core::CreateTableSpec {
            namespace: None,
            table_name: "invoices".to_string(),
            columns: vec![
                cairn_core::ColumnDefSpec {
                    name: "id".to_string(),
                    data_type: "BIGINT".to_string(),
                    nullable: false,
                    primary_key: true,
                    unique: false,
                    auto_increment: true,
                    default_value: None,
                    comment: None,
                },
                cairn_core::ColumnDefSpec {
                    name: "amount".to_string(),
                    data_type: "NUMERIC(10,2)".to_string(),
                    nullable: false,
                    primary_key: false,
                    unique: false,
                    auto_increment: false,
                    default_value: Some("0".to_string()),
                    comment: None,
                },
            ],
            if_not_exists: true,
            comment: None,
        }),
        Some("postgres"),
    )
    .unwrap();
    assert!(create_ddl.sql.contains("CREATE TABLE IF NOT EXISTS"));
    assert!(create_ddl.sql.contains("\"invoices\""));

    let src_tbl = cairn_core::TableMeta {
        name: "users".to_string(),
        kind: "TABLE".to_string(),
        columns: vec![cairn_core::ColumnMeta {
            name: "id".to_string(),
            data_type: "INTEGER".to_string(),
            nullable: false,
            is_primary_key: true,
            default_expr: None,
        }],
        indexes: Vec::new(),
        foreign_keys: Vec::new(),
        parent_table: None,
    };
    let dst_tbl = cairn_core::TableMeta {
        name: "users".to_string(),
        kind: "TABLE".to_string(),
        columns: vec![
            src_tbl.columns[0].clone(),
            cairn_core::ColumnMeta {
                name: "email".to_string(),
                data_type: "TEXT".to_string(),
                nullable: false,
                is_primary_key: false,
                default_expr: None,
            },
        ],
        indexes: Vec::new(),
        foreign_keys: Vec::new(),
        parent_table: None,
    };
    let diff = diff_table_schemas_impl(&src_tbl, &dst_tbl, Some("postgres")).unwrap();
    assert!(!diff.column_diffs.is_empty());
    assert!(diff.migration_sql.contains("ADD COLUMN"));

    // 5. Non-secret export_profiles_json & import_profiles_json (never leaks Keychain secrets!)
    let prof_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: prof_id,
                name: "Analytics PG".to_string(),
                engine: EngineId::Postgres,
                environment: EnvironmentTag::Staging,
                read_only: true,
                host: Some("analytics.internal".to_string()),
                port: Some(5432),
                database: Some("warehouse".to_string()),
                username: Some("analyst".to_string()),
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: Some(
                    r##"{"color":"#C25934","folder":"Analytics","favorite":true}"##.to_string(),
                ),
                cloud_auth: None,
            },
            password: Some("NEVER_EXPORT_THIS_SECRET_999".to_string()),
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    let exported = export_profiles_json_impl(&state).await.unwrap();
    assert_eq!(exported.count, 1);
    assert!(!exported.json.contains("NEVER_EXPORT_THIS_SECRET_999"));
    assert!(exported.json.contains("Analytics PG"));

    let imported = import_profiles_json_impl(&state, exported.json)
        .await
        .unwrap();
    assert_eq!(imported.imported_count, 1);
    assert_eq!(list_profiles_impl(&state).unwrap().len(), 2);

    // Audit records both export & import
    let hist = list_query_history_impl(&state, None, None, Some(50))
        .await
        .unwrap();
    assert!(hist
        .iter()
        .any(|h| h.redacted_sql.contains("EXPORT_PROFILES_JSON")));
    assert!(hist
        .iter()
        .any(|h| h.redacted_sql.contains("IMPORT_PROFILES_JSON")));

    // 6. Dry-run test_connection verifies SQLite & serde-tagged JSON payload without mutating state.connections
    assert!(state.connections.read().await.is_empty());
    let tc_req: TestConnectionRequest = serde_json::from_str(
        r#"{"engine":"sqlite","filePath":":memory:","environment":"development","readOnly":true}"#,
    )
    .unwrap();
    let tc_resp = test_connection_impl(&state, tc_req).await.unwrap();
    assert!(tc_resp.ok);
    assert_eq!(tc_resp.engine, EngineId::Sqlite);
    assert!(!tc_resp.tls_active);
    assert!(!tc_resp.ssh_active);
    assert!(
        state.connections.read().await.is_empty(),
        "test_connection MUST NOT register or mutate state.connections"
    );
}

async fn spawn_mock_openai_compat_server(
    captured_bodies: Arc<Mutex<Vec<String>>>,
    reply_content: String,
) -> u16 {
    use tokio::io::AsyncReadExt;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let bodies = Arc::clone(&captured_bodies);
            let reply = reply_content.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                let mut header_end: Option<usize> = None;

                while let Ok(n) = stream.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            let content_len = headers
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.trim()
                                        .eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + content_len);
                        }
                    }
                    if let Some(total) = expected_total {
                        if buf.len() >= total {
                            break;
                        }
                    }
                }

                if let Some(start) = header_end {
                    let body = String::from_utf8_lossy(&buf[start..]).into_owned();
                    if let Ok(mut guard) = bodies.lock() {
                        guard.push(body);
                    }
                }

                let response_json = serde_json::json!({
                    "id": "chatcmpl-mock-1",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": reply
                        },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 42,
                        "completion_tokens": 18
                    }
                })
                .to_string();
                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_json.len(),
                    response_json
                );
                let _ = stream.write_all(http_resp.as_bytes()).await;
            });
        }
    });

    port
}

#[tokio::test]
async fn tauri_ipc_ai_assist_sends_schema_only_zero_rows_and_classifies_queries() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // 1. Create active SQLite session containing sensitive row data that MUST NEVER be transmitted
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

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE accounts (id INTEGER PRIMARY KEY, email TEXT NOT NULL, tier TEXT); \
                  CREATE TABLE invoices (id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL, total_cents INTEGER); \
                  INSERT INTO accounts (id, email, tier) VALUES (1, 'TOP_SECRET_ROW_PII_DO_NOT_SEND_42@corp.internal', 'enterprise'); \
                  INSERT INTO invoices (id, account_id, total_cents) VALUES (10, 1, 999999);"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // 2. Spin up local loopback mock OpenAI-compatible AI server
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let mock_reply = "Read active accounts:\n```sql\nSELECT id, email FROM accounts LIMIT 10;\n```\nDangerous cleanup:\n```sql\nDROP TABLE accounts;\n```".to_string();
    let port = spawn_mock_openai_compat_server(Arc::clone(&captured), mock_reply).await;

    let saved = save_ai_config_impl(
        &state,
        SaveAiConfigRequest {
            provider: "openai_compatible".to_string(),
            model: Some("llama3.2".to_string()),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            aws_region: None,
            aws_access_key_id: None,
            max_tokens: Some(1024),
            include_schema_context: Some(true),
            api_key: None,
            aws_secret_access_key: None,
            aws_session_token: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(saved.provider, "openai_compatible");
    assert_eq!(saved.effective_model, "llama3.2");

    // 3. Even when air_gapped = true, strictly loopback openai_compatible remains allowed!
    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: true,
            ..get_app_settings_impl(&state).unwrap()
        },
    )
    .unwrap();
    let cfg_ag = get_ai_config_impl(&state).await.unwrap();
    assert!(cfg_ag.air_gapped);
    assert!(!cfg_ag.blocked_by_air_gap);

    // 4. Test AI connection probe against loopback server
    let probe = test_ai_connection_impl(&state, None).await.unwrap();
    assert!(probe.ok, "probe failed: {}", probe.detail);
    assert_eq!(probe.provider, "openai_compatible");
    assert_eq!(probe.model, "llama3.2");

    // 5. Run ai_assist against active SQLite session -> Schema-ONLY, 0 rows sent!
    let assist = ai_assist_impl(
        &state,
        AiAssistRequest {
            session_id: Some(conn.connection_id.to_string()),
            task_kind: AiTaskKind::GenerateQuery,
            prompt: "Show top accounts".to_string(),
            history: Vec::new(),
            current_sql: None,
            error_message: None,
            explain_plan_summary: None,
            locale: Some("en".to_string()),
            include_schema_context: Some(true),
        },
    )
    .await
    .unwrap();

    assert_eq!(assist.provider, "openai_compatible");
    assert_eq!(assist.model, "llama3.2");
    assert_eq!(assist.context_summary.rows_sent, 0);
    assert_eq!(assist.context_summary.tables_included, 2);
    assert_eq!(assist.context_summary.columns_included, 6);
    assert_eq!(assist.suggested_queries.len(), 2);
    assert_eq!(assist.suggested_queries[0].safety, AiQuerySafety::Read);
    assert!(assist.suggested_queries[0].can_auto_run_read_only);
    assert_eq!(
        assist.suggested_queries[1].safety,
        AiQuerySafety::Destructive
    );
    assert!(!assist.suggested_queries[1].can_auto_run_read_only);

    // Verify captured wire payload contains schema metadata and ZERO row values!
    let sent_bodies = captured.lock().unwrap().clone();
    assert_eq!(sent_bodies.len(), 2);
    assert!(sent_bodies[0].contains("Reply with OK"));
    let assist_body = &sent_bodies[1];
    assert!(assist_body.contains("accounts"));
    assert!(assist_body.contains("invoices"));
    assert!(assist_body.contains("total_cents"));
    assert!(
        !assist_body.contains("TOP_SECRET_ROW_PII_DO_NOT_SEND_42"),
        "ai_assist MUST NEVER send table row values to AI provider"
    );
    assert!(
        !assist_body.contains("999999"),
        "ai_assist MUST NEVER send numeric row values to AI provider"
    );

    // Verify ai_assist NEVER executed the suggested DROP TABLE query!
    let verify_rows = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT COUNT(*) FROM accounts".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(verify_rows.result.total_rows, 1);

    // Verify redacted AI_ASSIST audit log entry exists
    let hist = list_query_history_impl(&state, None, None, Some(50))
        .await
        .unwrap();
    assert!(hist.iter().any(|h| h
        .redacted_sql
        .contains("AI_ASSIST provider=openai_compatible")));
    assert!(hist.iter().any(|h| h
        .redacted_sql
        .contains("AI_TEST_CONNECTION provider=openai_compatible")));

    // Verify empty / oversized prompts are rejected cleanly
    assert!(matches!(
        ai_assist_impl(
            &state,
            AiAssistRequest {
                session_id: None,
                task_kind: AiTaskKind::Chat,
                prompt: "   ".to_string(),
                history: Vec::new(),
                current_sql: None,
                error_message: None,
                explain_plan_summary: None,
                locale: None,
                include_schema_context: Some(false),
            },
        )
        .await
        .unwrap_err(),
        CairnError::InvalidInput(_)
    ));

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_update_app_settings_preserves_ai_and_mcp_config() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // Persist custom BYOK AI and MCP settings first.
    let mut seeded = get_app_settings_impl(&state).unwrap();
    seeded.ai = cairn_store::AiSettings {
        provider: "gemini".to_string(),
        model: "gemini-2.5-flash".to_string(),
        base_url: None,
        aws_region: "ap-northeast-1".to_string(),
        aws_access_key_id: None,
        max_tokens: 4096,
        include_schema_context: false,
    };
    seeded.mcp = cairn_store::McpSettings {
        port: 48123,
        allowed_profile_ids: vec![uuid::Uuid::new_v4().to_string()],
        include_production_profiles: true,
        max_rows: 250,
    };
    state.store.settings().set(&seeded).unwrap();

    // Simulate general Settings UI payload omitting `ai` and `mcp` entirely while toggling
    // theme, locale, Air-Gapped mode, and updater preferences.
    let ui_payload: cairn_desktop_lib::commands::UpdateAppSettingsPayload = serde_json::from_str(
        r#"{
            "air_gapped": true,
            "default_page_size": 500,
            "theme": "light",
            "locale": "ja",
            "auto_check_updates": false,
            "update_channel": "beta",
            "update_feed_url": null,
            "skipped_update_version": "0.2.1"
        }"#,
    )
    .unwrap();
    cairn_desktop_lib::commands::update_app_settings_payload_impl(&state, ui_payload).unwrap();

    let after_ui = get_app_settings_impl(&state).unwrap();
    assert!(after_ui.air_gapped);
    assert_eq!(after_ui.default_page_size, 500);
    assert_eq!(after_ui.theme, "light");
    assert_eq!(after_ui.locale, "ja");
    assert!(!after_ui.auto_check_updates);
    assert_eq!(after_ui.update_channel, "beta");
    assert_eq!(after_ui.update_feed_url, None);
    assert_eq!(after_ui.skipped_update_version.as_deref(), Some("0.2.1"));
    assert_eq!(after_ui.ai, seeded.ai, "BYOK AI settings must NOT be wiped");
    assert_eq!(after_ui.mcp, seeded.mcp, "MCP settings must NOT be wiped");

    // Also verify `update_app_settings_impl` with `..AppSettings::default()` preserves AI & MCP.
    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: false,
            theme: "dark".to_string(),
            ..AppSettings::default()
        },
    )
    .unwrap();
    let after_impl = get_app_settings_impl(&state).unwrap();
    assert!(!after_impl.air_gapped);
    assert_eq!(after_impl.theme, "dark");
    assert_eq!(after_impl.ai, seeded.ai);
    assert_eq!(after_impl.mcp, seeded.mcp);
}

#[tokio::test]
async fn tauri_ipc_explain_sql_forwards_params_and_multistmt_tx_rolls_back_on_error() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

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

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE orders (id INTEGER PRIMARY KEY, note TEXT NOT NULL); INSERT INTO orders VALUES (1, 'seed');".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // 1. Verify `explain_sql_impl` binds `params` cleanly without failing on `:id` placeholder.
    let mut params = std::collections::HashMap::new();
    params.insert("id".to_string(), ParamBindValue::Int(1));
    let explained = explain_sql_impl(
        &state,
        conn.connection_id,
        "SELECT id, note FROM orders WHERE id = :id".to_string(),
        Some(false),
        Some(false),
        None,
        Some(params),
    )
    .await
    .unwrap();
    assert!(explained.result.is_result_set);
    assert!(explained.result.total_rows >= 1);

    // 2. Multi-statement script inside `BEGIN; ...; <failing stmt>; COMMIT;` must automatically
    //    issue `ROLLBACK` so the connection is NOT left stuck inside an open/aborted transaction.
    let failed = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "BEGIN; INSERT INTO orders VALUES (2, 'should_rollback'); INSERT INTO missing_table VALUES (3); COMMIT;".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await;
    assert!(failed.is_err());

    // Subsequent transaction MUST succeed cleanly (no "cannot start a transaction within a transaction")
    // and row 2 MUST have been rolled back!
    let recovery = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "BEGIN; INSERT INTO orders VALUES (3, 'after_recovery'); COMMIT; SELECT id FROM orders ORDER BY id;".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(recovery.result.total_rows, 2);

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn tauri_ipc_progressive_first_page_streaming_preemption_and_cleanup() {
    use cairn_desktop_lib::commands::get_result_session_status_impl;
    use std::time::{Duration, Instant};

    let dir = tempdir().unwrap();
    let spill_root = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill_root.clone()).unwrap();

    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(true),
        },
    )
    .await
    .unwrap();

    // 1. Run a 150,000-row read query: returns first segment immediately via progressive streaming.
    let resp = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 150000) SELECT x, 'row-' || x AS label FROM cnt".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    let session_id = resp.result.session_id.expect("progressive session_id");
    assert!(resp.result.total_rows >= 4_096);

    // Page 0 MUST be immediately fetchable regardless of whether background spill finished yet.
    let page0 = fetch_arrow_page_impl(&state, session_id, 0, 200)
        .await
        .unwrap();
    let r0 = arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(page0), None).unwrap();
    let b0: Vec<arrow_array::RecordBatch> = r0.map(|r| r.unwrap()).collect();
    let rows0: usize = b0.iter().map(arrow_array::RecordBatch::num_rows).sum();
    assert_eq!(rows0, 200);

    // Poll until background spill completes.
    let wait_start = Instant::now();
    let mut final_status = get_result_session_status_impl(&state, session_id)
        .await
        .unwrap();
    while final_status.is_streaming && wait_start.elapsed() < Duration::from_secs(15) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        final_status = get_result_session_status_impl(&state, session_id)
            .await
            .unwrap();
    }
    assert!(
        !final_status.is_streaming,
        "progressive stream should complete within timeout"
    );
    assert_eq!(final_status.error, None);
    assert_eq!(final_status.total_rows, 150_000);

    // Tail slice [149_800 .. 150_000) must be exact across segments.
    let tail_bytes = fetch_arrow_page_impl(&state, session_id, 149_800, 200)
        .await
        .unwrap();
    let rt =
        arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(tail_bytes), None).unwrap();
    let bt: Vec<arrow_array::RecordBatch> = rt.map(|r| r.unwrap()).collect();
    let tail_rows: usize = bt.iter().map(arrow_array::RecordBatch::num_rows).sum();
    assert_eq!(tail_rows, 200);

    // Full-column stats across all progressive segments.
    let stats = compute_column_stats_impl(&state, session_id, 0, Some(5))
        .await
        .unwrap();
    assert_eq!(stats.total_rows, 150_000);
    assert_eq!(stats.min_value.as_deref(), Some("1"));
    assert_eq!(stats.max_value.as_deref(), Some("150000"));

    // 2. Start a massive 2,000,000-row stream and immediately preempt with a new query on the same
    //    connection: must cleanly cancel the prior stream without deadlocking or failing the new query.
    let huge = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 2000000) SELECT x, 'v-' || x AS v FROM cnt".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let huge_sid = huge.result.session_id.unwrap();

    let quick = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT 42 AS answer".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(quick.result.total_rows, 1);
    assert!(!quick.result.is_streaming);

    // Clean up all sessions and disconnect; zero `.arrow` spill files may remain.
    close_result_session_impl(&state, session_id).await.unwrap();
    close_result_session_impl(&state, huge_sid).await.unwrap();
    if let Some(qsid) = quick.result.session_id {
        close_result_session_impl(&state, qsid).await.unwrap();
    }
    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();

    // Give any cancelled background task a brief moment to drop its Arc.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let pid_dir = cairn_core::pid_spill_dir(&spill_root);
    if pid_dir.exists() {
        let remaining: Vec<_> = std::fs::read_dir(&pid_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("arrow"))
            .collect();
        assert!(
            remaining.is_empty(),
            "expected zero leaked .arrow spill files, found {:?}",
            remaining
        );
    }
}
