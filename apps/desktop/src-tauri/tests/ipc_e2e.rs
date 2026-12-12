use std::io::Cursor;
use std::sync::{Arc, Mutex};

use arrow_array::{Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{
    CairnError, ConnectionConfig, CredentialKind, EngineId, EnvironmentTag, KvValueType,
};
use cairn_desktop_lib::commands::{
    close_result_session_impl, connect_redis_impl, connect_spanner_sidecar_impl,
    connect_sqlite_impl, delete_profile_impl, disconnect_source_impl, execute_kv_command_impl,
    execute_sql_impl, fetch_arrow_page_impl, get_app_settings_impl, get_cached_schema_impl,
    get_effective_security_policy_impl, get_kv_value_impl, inject_uri_credentials,
    introspect_schema_impl, introspect_sqlite_impl, list_profiles_impl, percent_encode_userinfo,
    resolve_spanner_sidecar_binary, resolve_spanner_sidecar_binary_from_dirs, save_profile_impl,
    scan_kv_keys_impl, update_app_settings_impl, ConnectRedisRequest, ConnectSpannerSidecarRequest,
    ConnectSqliteRequest, ExecuteKvCommandRequest, ExecuteSqlRequest, SaveProfileRequest,
};
use cairn_desktop_lib::state::AppState;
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
            },
            password: Some("vault-only-secret".to_string()),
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
            "emulatorHost": "127.0.0.1:9010"
        }"#,
    )
    .unwrap();
    assert!(parsed_req.binary_path.is_none());

    // Explicit binary path override always takes precedence.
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
            emulator_host: Some("127.0.0.1:9010".to_string()),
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
            },
            password: Some("p@ss:valkey/1".to_string()),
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
            },
            password: Some("s3cr@t".to_string()),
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
