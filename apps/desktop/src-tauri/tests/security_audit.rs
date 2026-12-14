use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_core::{
    AiChatMessage, AiProviderId, AiTaskKind, CairnError, CairnResult, CollectionMeta,
    ConnectionConfig, CredentialKind, DataSourceDriver, DefaultSafetyPolicy, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, EnvironmentTag, ExecutionContext,
    HealthStatus, MemoryCredentialProvider, NdjsonPageWriter, Paradigm, ParamBindValue, Redactor,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SecretString, SqlDialect,
};
use cairn_desktop_lib::ai_commands::{
    ai_assist_impl, ai_provider_keychain_id, clear_ai_credentials_impl, get_ai_config_impl,
    save_ai_config_impl, test_ai_connection_impl, AiAssistRequest, SaveAiConfigRequest,
    TestAiConnectionRequest,
};
#[cfg(unix)]
use cairn_desktop_lib::commands::export_result_to_path_impl;
use cairn_desktop_lib::commands::{
    check_for_updates_preflight_impl, connect_memcached_impl, connect_mongodb_impl,
    connect_mysql_impl, connect_postgres_impl, connect_redis_impl, connect_spanner_sidecar_impl,
    connect_sqlite_impl, execute_sql_impl, explain_sql_structured_impl, export_result_session_impl,
    export_sql_dump_to_path_impl, fetch_arrow_page_impl, fetch_ndjson_page_impl,
    import_data_to_table_impl, insert_document_impl, is_internal_cairn_store_path,
    is_local_spanner_emulator, is_trusted_googleapis_endpoint, kill_server_process_impl,
    list_query_history_impl, parse_mongo_uri_tls_flags, remove_known_host_impl,
    resolve_expected_spanner_sha256, resolve_spanner_sidecar_binary_strict,
    sanitize_export_filename, save_profile_impl, set_connection_read_only_impl,
    strip_leading_explain_clause, test_connection_impl, trust_known_host_impl,
    update_app_settings_impl, verify_profile_pinning_for_keychain, ConnectBigqueryRequest,
    ConnectCassandraRequest, ConnectClickhouseRequest, ConnectCouchdbRequest,
    ConnectDynamodbRequest, ConnectElasticsearchRequest, ConnectLibsqlRequest,
    ConnectMemcachedRequest, ConnectMongodbRequest, ConnectMysqlRequest, ConnectPostgresRequest,
    ConnectRedisRequest, ConnectSpannerSidecarRequest, ConnectSqlServerRequest,
    ConnectSqliteRequest, ExecuteSqlRequest, KeychainPinCheck, SaveProfileRequest, SshConnectInput,
    TestConnectionRequest, MAX_PAGE_LIMIT,
};
use cairn_desktop_lib::demo::{connect_demo_sqlite_impl, ConnectDemoSqliteRequest};
use cairn_desktop_lib::ensure_rustls_crypto_provider;
use cairn_desktop_lib::state::{ActiveConnection, AppState};
use cairn_desktop_lib::updater::{
    load_enterprise_policy, load_enterprise_policy_fail_closed,
    load_merged_enterprise_policy_fail_closed, windows_enterprise_policy_paths_from,
    EffectiveSecurityPolicy, EnterprisePolicy, MAX_ENTERPRISE_POLICY_BYTES,
};
use cairn_drivers_nosql::RedisTopologyConfig;
use cairn_store::{AppSettings, Store, StoreAuditSink};
use serde_json::Value;
use tempfile::tempdir;

#[test]
fn tauri_conf_enforces_strict_csp_and_signed_updater_version_pinning() {
    let raw = include_str!("../tauri.conf.json");
    let conf: Value = serde_json::from_str(raw).unwrap();

    // 1. Strict CSP verification
    let csp = conf["app"]["security"]["csp"].as_str().unwrap();
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("script-src 'self';"));
    assert!(
        !csp.contains("script-src 'self' 'unsafe-inline'") && !csp.contains("'unsafe-eval'"),
        "CSP must never allow inline scripts or eval: {csp}"
    );
    assert!(csp.contains("object-src 'none'"));
    assert!(csp.contains("base-uri 'none'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("form-action 'none'"));
    assert!(csp.contains("frame-src 'none'"));
    assert!(csp.contains("worker-src 'none'"));
    assert!(csp.contains("media-src 'none'"));
    assert!(csp.contains("connect-src 'self' ipc: http://ipc.localhost;"));

    // 2. Signed updater with downgrade protection (requireSignedVersion = true, allowDowngrades = false)
    let updater = &conf["plugins"]["updater"];
    assert_eq!(updater["requireSignedVersion"].as_bool(), Some(true));
    assert_eq!(updater["allowDowngrades"].as_bool(), Some(false));
    assert!(updater["pubkey"].as_str().is_some_and(|k| !k.is_empty()));
}

#[test]
fn capabilities_default_is_strictly_least_privilege() {
    let raw = include_str!("../capabilities/default.json");
    let cap: Value = serde_json::from_str(raw).unwrap();

    let perms = cap["permissions"].as_array().unwrap();
    assert_eq!(perms.len(), 1);
    assert_eq!(perms[0].as_str(), Some("core:default"));
    assert!(
        !raw.contains("shell:allow-execute")
            && !raw.contains("fs:allow-write")
            && !raw.contains("http:default")
            && !raw.contains("updater:default"),
        "Default capabilities must not grant arbitrary shell, FS, wildcard HTTP, or direct updater permissions"
    );
}

#[test]
fn rustls_default_crypto_provider_prevents_dual_provider_panic() {
    ensure_rustls_crypto_provider();
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    // Intentionally exercise the default-provider entry point used by downstream crates
    // (`redis`, `mongodb`, `reqwest`) when both `ring` and `aws_lc_rs` features unify.
    #[allow(deprecated)]
    let cfg = rustls::ClientConfig::builder()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    assert!(cfg.alpn_protocols.is_empty());
}

#[test]
fn air_gapped_and_enterprise_policy_completely_disable_updater_and_telemetry() {
    let dir = tempdir().unwrap();
    let policy_path = dir.path().join("policy.json");

    // 1. User settings Air-Gapped = false, no enterprise policy -> updater enabled, telemetry false
    let user_online = AppSettings {
        air_gapped: false,
        ..AppSettings::default()
    };
    let eff_online = EffectiveSecurityPolicy::resolve(&user_online, None);
    assert!(!eff_online.air_gapped);
    assert!(eff_online.updater_enabled);
    assert!(eff_online.require_signed_version);
    assert!(!eff_online.telemetry_enabled);

    // 2. User sets Air-Gapped = true -> updater disabled immediately
    let user_airgapped = AppSettings {
        air_gapped: true,
        ..AppSettings::default()
    };
    let eff_user_ag = EffectiveSecurityPolicy::resolve(&user_airgapped, None);
    assert!(eff_user_ag.air_gapped);
    assert!(!eff_user_ag.updater_enabled);
    assert!(!eff_user_ag.telemetry_enabled);

    // 3. Enterprise read-only policy overrides user online setting!
    let ent_policy = EnterprisePolicy {
        force_air_gapped: true,
        disable_updater: true,
        enforce_read_only_production: true,
        forbid_invalid_tls_certs: true,
        require_signed_version: true,
    };
    std::fs::write(&policy_path, serde_json::to_string(&ent_policy).unwrap()).unwrap();
    let loaded = load_enterprise_policy(&policy_path).unwrap().unwrap();
    let eff_managed = EffectiveSecurityPolicy::resolve(&user_online, Some(&loaded));

    assert!(eff_managed.managed_by_enterprise_policy);
    assert!(eff_managed.air_gapped);
    assert!(!eff_managed.updater_enabled);
    assert!(eff_managed.enforce_read_only_production);
    assert!(eff_managed.require_signed_version);
    assert!(!eff_managed.telemetry_enabled);

    // 4. Malformed enterprise policy file MUST fail closed (never fail open!)
    let corrupt_path = dir.path().join("corrupt-policy.json");
    std::fs::write(&corrupt_path, "{ not valid json !!!").unwrap();
    assert!(load_enterprise_policy(&corrupt_path).is_err());
    let fail_closed = load_enterprise_policy_fail_closed(&corrupt_path).unwrap();
    let eff_corrupt = EffectiveSecurityPolicy::resolve(&user_online, Some(&fail_closed));
    assert!(eff_corrupt.managed_by_enterprise_policy);
    assert!(eff_corrupt.air_gapped);
    assert!(!eff_corrupt.updater_enabled);
    assert!(eff_corrupt.enforce_read_only_production);
    assert!(eff_corrupt.require_signed_version);
    assert!(!eff_corrupt.telemetry_enabled);
}

#[tokio::test]
async fn enterprise_policy_enforces_read_only_production_and_air_gap_across_connections() {
    let dir = tempdir().unwrap();
    let policy_path = dir.path().join("policy.json");
    let ent_policy = EnterprisePolicy {
        force_air_gapped: true,
        disable_updater: true,
        enforce_read_only_production: true,
        forbid_invalid_tls_certs: true,
        require_signed_version: true,
    };
    std::fs::write(&policy_path, serde_json::to_string(&ent_policy).unwrap()).unwrap();

    let state = AppState::in_memory_for_test(dir.path().join("spill"))
        .unwrap()
        .with_enterprise_policy_path(policy_path);

    // 1. Production connection requesting read_only=false MUST be forced read_only=true
    let conn = connect_sqlite_impl(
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
    assert!(conn.read_only);

    let write_err = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE forbidden (id INT)".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(write_err, CairnError::ReadOnlyViolation(_)));

    // 2. Runtime attempt to relax Production read-only MUST be denied by policy
    let relax_err = set_connection_read_only_impl(&state, conn.connection_id, false)
        .await
        .unwrap_err();
    assert!(matches!(relax_err, CairnError::PolicyDenied(_)));

    // 3. Enterprise force_air_gapped blocks external-network Spanner sidecar even when user air_gapped=false
    let spanner_err = connect_spanner_sidecar_impl(
        &state,
        ConnectSpannerSidecarRequest {
            profile_id: None,
            binary_path: None,
            expected_sha256: None,
            project_id: "prod-proj".to_string(),
            instance_id: "prod-inst".to_string(),
            database_id: "prod-db".to_string(),
            dialect: Some("google_sql".to_string()),
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
            stale_read_secs: None,
            emulator_host: None,
            access_token: None,
            read_timestamp_rfc3339: None,
            cloud_auth: None,
            gcp_service_account_json: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(spanner_err, CairnError::PolicyDenied(_)));

    // 4. Non-loopback emulator_host MUST NOT bypass Air-Gapped mode!
    for spoofed in [
        "https://spanner.googleapis.com",
        "http://localhost@evil.com:9020",
        "http://127.0.0.1.attacker.io:9020",
        "169.254.169.254:80",
    ] {
        let spoof_err = connect_spanner_sidecar_impl(
            &state,
            ConnectSpannerSidecarRequest {
                profile_id: None,
                binary_path: None,
                expected_sha256: None,
                project_id: "prod-proj".to_string(),
                instance_id: "prod-inst".to_string(),
                database_id: "prod-db".to_string(),
                dialect: Some("google_sql".to_string()),
                environment: Some(EnvironmentTag::Production),
                read_only: Some(true),
                stale_read_secs: None,
                emulator_host: Some(spoofed.to_string()),
                access_token: None,
                read_timestamp_rfc3339: None,
                cloud_auth: None,
                gcp_service_account_json: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(spoof_err, CairnError::PolicyDenied(_)),
            "expected PolicyDenied for spoofed emulator_host `{spoofed}`, got: {spoof_err:?}"
        );
    }
}

#[test]
fn spanner_emulator_loopback_validation_and_export_filename_sanitization() {
    // Allowed local/mock emulators
    for ok in [
        "mock://local",
        "MOCK://unit-test",
        "localhost:9020",
        "http://localhost:9020",
        "https://127.0.0.1:9020/v1",
        "127.0.0.1:9020",
        "[::1]:9020",
        "http://[::1]:9020",
        "::1",
    ] {
        assert!(
            is_local_spanner_emulator(ok),
            "expected `{ok}` to be recognized as local emulator"
        );
    }

    // Blocked remote/spoofed/malformed hosts
    for bad in [
        "",
        "   ",
        "https://spanner.googleapis.com",
        "http://localhost@evil.com:9020",
        "http://127.0.0.1.evil.com:9020",
        "http://localhost.evil.com:9020",
        "0.0.0.0:9020",
        "169.254.169.254:80",
        "file:///etc/passwd",
        "http://127.0.0.1:9020\nHost: evil",
        "localhost:99999",
    ] {
        assert!(
            !is_local_spanner_emulator(bad),
            "expected `{bad}` to be rejected as non-local"
        );
    }

    // Safe export filenames
    assert_eq!(
        sanitize_export_filename("users_2026-12-13.csv").unwrap(),
        "users_2026-12-13.csv"
    );
    assert_eq!(
        sanitize_export_filename("  report.ndjson  ").unwrap(),
        "report.ndjson"
    );

    // Path traversal / reserved device / control-char rejection
    for bad_name in [
        "",
        "   ",
        "../evil.csv",
        "..\\evil.csv",
        "/etc/passwd",
        "C:\\Windows\\evil.csv",
        "sub/dir.csv",
        "foo..bar.csv",
        ".hidden",
        "trailing.",
        "CON.csv",
        "nul.json",
        "COM1",
        "bad\0name.csv",
        "line\nbreak.csv",
        "bad<angle>.csv",
        "bad\"quote.csv",
        "bad|pipe.csv",
        "bad?wild*.csv",
        "...leading.csv",
        "trailing...",
    ] {
        assert!(
            sanitize_export_filename(bad_name).is_err(),
            "expected sanitize_export_filename to reject `{bad_name}`"
        );
    }

    // EXPLAIN prefix stripping prevents EXPLAIN EXPLAIN
    assert_eq!(
        strip_leading_explain_clause(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT * FROM users",
            cairn_core::SqlDialect::Postgres
        ),
        "SELECT * FROM users"
    );
    assert_eq!(
        strip_leading_explain_clause(
            "EXPLAIN QUERY PLAN SELECT id FROM items",
            cairn_core::SqlDialect::Sqlite
        ),
        "SELECT id FROM items"
    );
    assert_eq!(
        strip_leading_explain_clause(
            "EXPLAIN FORMAT=JSON SELECT 1",
            cairn_core::SqlDialect::Mysql
        ),
        "SELECT 1"
    );
}

#[test]
fn sidecar_release_resolver_rejects_arbitrary_binary_path_and_dev_fallbacks() {
    let dir = tempdir().unwrap();
    let parent_dir = dir.path().join("parent");
    let exe_dir = parent_dir.join("exe");
    let binaries_dir = dir.path().join("binaries");
    std::fs::create_dir_all(&exe_dir).unwrap();
    std::fs::create_dir_all(&binaries_dir).unwrap();

    let suffix = std::env::consts::EXE_SUFFIX;
    let plain_name = format!("cairn-plugin-spanner{suffix}");
    std::fs::write(parent_dir.join(&plain_name), b"parent-stub").unwrap();
    std::fs::write(binaries_dir.join(&plain_name), b"manifest-stub").unwrap();

    // Release mode (`allow_dev_overrides = false`) strictly rejects arbitrary IPC binaryPath
    let custom_err = resolve_spanner_sidecar_binary_strict(
        Some("/bin/sh"),
        false,
        Some(&exe_dir),
        Some(&binaries_dir),
    )
    .unwrap_err();
    assert!(matches!(custom_err, CairnError::PolicyDenied(_)));

    // Release mode does NOT fall back to parent dir or manifest binaries dir
    let fallback_err =
        resolve_spanner_sidecar_binary_strict(None, false, Some(&exe_dir), Some(&binaries_dir))
            .unwrap_err();
    assert!(matches!(fallback_err, CairnError::NotFound(_)));

    // Release mode ONLY resolves bundled sibling inside exe_dir
    let bundled = exe_dir.join(&plain_name);
    std::fs::write(&bundled, b"bundled-stub").unwrap();
    assert_eq!(
        resolve_spanner_sidecar_binary_strict(None, false, Some(&exe_dir), Some(&binaries_dir))
            .unwrap(),
        bundled
    );
}

#[test]
fn check_for_updates_preflight_blocks_dynamically_when_air_gapped_toggled_at_runtime() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();
    state.set_updater_registered(true);

    let mut raw_key = [0x55u8; 42];
    raw_key[0..2].copy_from_slice(b"Ed");
    let valid_pubkey = STANDARD.encode(format!(
        "untrusted comment: cairn prod release key\n{}",
        STANDARD.encode(raw_key)
    ));

    // Online + valid key + registered -> allowed
    let online_status =
        check_for_updates_preflight_impl(&state, Some(&valid_pubkey), "0.1.0").unwrap();
    assert!(online_status.allowed);
    assert!(!online_status.air_gapped);

    // Toggle Air-Gapped ON at runtime -> blocked immediately even though plugin was registered at boot!
    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: true,
            ..AppSettings::default()
        },
    )
    .unwrap();
    let air_gapped_status =
        check_for_updates_preflight_impl(&state, Some(&valid_pubkey), "0.1.0").unwrap();
    assert!(!air_gapped_status.allowed);
    assert!(air_gapped_status.air_gapped);

    // Toggle Air-Gapped OFF, but unregistered -> blocked with restart hint (no panic)
    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: false,
            ..AppSettings::default()
        },
    )
    .unwrap();
    state.set_updater_registered(false);
    let restart_status =
        check_for_updates_preflight_impl(&state, Some(&valid_pubkey), "0.1.0").unwrap();
    assert!(!restart_status.allowed);
    assert!(restart_status.reason.contains("Restart"));
}

#[test]
fn secret_bearing_ipc_requests_redact_debug_output() {
    let ssh = SshConnectInput {
        ssh_host: "bastion.internal".to_string(),
        ssh_port: Some(22),
        username: "ops".to_string(),
        password: Some("SSH_PASS_SECRET_99".to_string()),
        private_key_pem: Some("-----BEGIN OPENSSH PRIVATE KEY-----\nSUPER_SECRET_KEY".to_string()),
        passphrase: Some("KEY_PASSPHRASE_77".to_string()),
        trust_on_first_use: Some(false),
    };
    let ssh_dbg = format!("{ssh:?}");
    assert!(!ssh_dbg.contains("SSH_PASS_SECRET_99"));
    assert!(!ssh_dbg.contains("SUPER_SECRET_KEY"));
    assert!(!ssh_dbg.contains("KEY_PASSPHRASE_77"));

    let pg_req = ConnectPostgresRequest {
        profile_id: None,
        engine: Some(EngineId::Postgres),
        host: "pg.internal".to_string(),
        port: Some(5432),
        database: "app".to_string(),
        username: "svc".to_string(),
        password: Some("PG_SUPER_SECRET".to_string()),
        environment: Some(EnvironmentTag::Production),
        read_only: Some(true),
        tls: None,
        ssh: Some(ssh),
        cloud_auth: None,
        aws_access_key_id: None,
        aws_secret_access_key: None,
        aws_session_token: None,
        gcp_service_account_json: None,
        azure_client_secret: None,
        azure_session_token_id: None,
        connect_timeout_ms: None,
    };
    assert!(!format!("{pg_req:?}").contains("PG_SUPER_SECRET"));

    let mysql_req = ConnectMysqlRequest {
        profile_id: None,
        engine: Some(EngineId::TiDb),
        host: "tidb.internal".to_string(),
        port: Some(4000),
        database: Some("app".to_string()),
        username: "svc".to_string(),
        password: Some("MYSQL_SUPER_SECRET".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        ssh: None,
        cloud_auth: None,
        aws_access_key_id: None,
        aws_secret_access_key: None,
        aws_session_token: None,
        gcp_service_account_json: None,
        azure_client_secret: None,
        azure_session_token_id: None,
        connect_timeout_ms: None,
    };
    assert!(!format!("{mysql_req:?}").contains("MYSQL_SUPER_SECRET"));

    let mongo_req = ConnectMongodbRequest {
        profile_id: None,
        connection_uri: "mongodb+srv://svc:MONGO_URI_SECRET@cluster0.internal/prod".to_string(),
        default_database: "prod".to_string(),
        environment: None,
        read_only: Some(true),
        prefer_secondary_read: Some(true),
        default_max_time_ms: Some(5000),
        tls_enabled: true,
        connect_timeout_ms: None,
    };
    assert!(!format!("{mongo_req:?}").contains("MONGO_URI_SECRET"));

    let spanner_req = ConnectSpannerSidecarRequest {
        profile_id: None,
        binary_path: None,
        expected_sha256: None,
        project_id: "proj".to_string(),
        instance_id: "inst".to_string(),
        database_id: "db".to_string(),
        dialect: Some("google_sql".to_string()),
        environment: Some(EnvironmentTag::Production),
        read_only: Some(true),
        stale_read_secs: None,
        emulator_host: None,
        access_token: Some("ya29.SPANNER_OAUTH_SECRET_TOKEN".to_string()),
        read_timestamp_rfc3339: None,
        cloud_auth: None,
        gcp_service_account_json: None,
    };
    assert!(!format!("{spanner_req:?}").contains("SPANNER_OAUTH_SECRET_TOKEN"));

    let redis_req = ConnectRedisRequest {
        profile_id: None,
        engine: Some(EngineId::Valkey),
        topology: RedisTopologyConfig::Standalone {
            url: "rediss://acl:REDIS_URI_SECRET@cache.internal:6379/0".to_string(),
        },
        environment: None,
        read_only: Some(true),
        connect_timeout_ms: None,
    };
    assert!(!format!("{redis_req:?}").contains("REDIS_URI_SECRET"));

    // Round-4 multi-engine connect request structs MUST redact all secrets in Debug output
    let ch_req = ConnectClickhouseRequest {
        profile_id: None,
        host: "ch.internal".to_string(),
        port: Some(8443),
        database: Some("analytics".to_string()),
        username: Some("default".to_string()),
        password: Some("CH_SECRET_KEY_11".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        ssh: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    assert!(!format!("{ch_req:?}").contains("CH_SECRET_KEY_11"));

    let bq_req = ConnectBigqueryRequest {
        profile_id: None,
        project_id: "my-gcp-proj".to_string(),
        dataset: None,
        location: None,
        access_token: Some("ya29.BQ_SECRET_TOKEN_22".to_string()),
        endpoint_url: None,
        maximum_bytes_billed: None,
        environment: None,
        read_only: Some(true),
        tls: None,
        cloud_auth: None,
        gcp_service_account_json: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    assert!(!format!("{bq_req:?}").contains("BQ_SECRET_TOKEN_22"));

    let libsql_req = ConnectLibsqlRequest {
        profile_id: None,
        url: "libsql://db.turso.io".to_string(),
        auth_token: Some("TURSO_JWT_SECRET_33".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    assert!(!format!("{libsql_req:?}").contains("TURSO_JWT_SECRET_33"));

    let cass_req = ConnectCassandraRequest {
        profile_id: None,
        host: "cass.internal".to_string(),
        port: Some(9042),
        keyspace: Some("app".to_string()),
        username: Some("svc".to_string()),
        password: Some("CASS_PASS_SECRET_44".to_string()),
        consistency: None,
        environment: None,
        read_only: Some(true),
        tls: None,
        ssh: None,
        connect_timeout_ms: None,
    };
    assert!(!format!("{cass_req:?}").contains("CASS_PASS_SECRET_44"));

    let mssql_req = ConnectSqlServerRequest {
        profile_id: None,
        host: "sql.internal".to_string(),
        port: Some(1433),
        database: Some("app".to_string()),
        username: "sa".to_string(),
        password: Some("MSSQL_PASS_SECRET_55".to_string()),
        access_token: Some("AZURE_TOKEN_SECRET_56".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        tls_strict_tds8: None,
        ssh: None,
        cloud_auth: None,
        aws_access_key_id: None,
        aws_secret_access_key: None,
        aws_session_token: None,
        gcp_service_account_json: None,
        azure_client_secret: None,
        azure_session_token_id: None,
        connect_timeout_ms: None,
    };
    let mssql_dbg = format!("{mssql_req:?}");
    assert!(!mssql_dbg.contains("MSSQL_PASS_SECRET_55"));
    assert!(!mssql_dbg.contains("AZURE_TOKEN_SECRET_56"));

    let es_req = ConnectElasticsearchRequest {
        profile_id: None,
        endpoint_url: "https://es.internal:9200".to_string(),
        auth_mode: Some("api_key".to_string()),
        username: None,
        password: Some("ES_PASS_SECRET_66".to_string()),
        api_key: Some("ES_APIKEY_SECRET_67".to_string()),
        bearer_token: Some("ES_BEARER_SECRET_68".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    let es_dbg = format!("{es_req:?}");
    assert!(!es_dbg.contains("ES_PASS_SECRET_66"));
    assert!(!es_dbg.contains("ES_APIKEY_SECRET_67"));
    assert!(!es_dbg.contains("ES_BEARER_SECRET_68"));

    let ddb_req = ConnectDynamodbRequest {
        profile_id: None,
        region: "us-east-1".to_string(),
        access_key_id: "AKIA_TEST_KEY".to_string(),
        secret_access_key: Some("AWS_SECRET_KEY_77".to_string()),
        session_token: Some("AWS_SESSION_TOK_78".to_string()),
        endpoint_url: None,
        environment: None,
        read_only: Some(true),
        tls: None,
        cloud_auth: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    let ddb_dbg = format!("{ddb_req:?}");
    assert!(!ddb_dbg.contains("AKIA_TEST_KEY"));
    assert!(!ddb_dbg.contains("AWS_SECRET_KEY_77"));
    assert!(!ddb_dbg.contains("AWS_SESSION_TOK_78"));

    let couch_req = ConnectCouchdbRequest {
        profile_id: None,
        endpoint_url: "https://couch.internal:6984".to_string(),
        default_database: Some("app".to_string()),
        username: Some("admin".to_string()),
        password: Some("COUCH_PASS_SECRET_88".to_string()),
        bearer_token: Some("COUCH_BEARER_SECRET_89".to_string()),
        environment: None,
        read_only: Some(true),
        tls: None,
        connect_timeout_ms: None,
        io_timeout_ms: None,
    };
    let couch_dbg = format!("{couch_req:?}");
    assert!(!couch_dbg.contains("COUCH_PASS_SECRET_88"));
    assert!(!couch_dbg.contains("COUCH_BEARER_SECRET_89"));
    assert!(
        !format!("{:?}", TestConnectionRequest::DynamoDb(ddb_req)).contains("AWS_SECRET_KEY_77")
    );

    let mut secrets = HashMap::new();
    secrets.insert(CredentialKind::ApiToken, "TOKEN_SECRET_XYZ".to_string());
    let save_req = SaveProfileRequest {
        profile: ConnectionConfig {
            profile_id: uuid::Uuid::new_v4(),
            name: "Prod".to_string(),
            engine: EngineId::Postgres,
            environment: EnvironmentTag::Production,
            read_only: true,
            host: Some("pg.internal".to_string()),
            port: Some(5432),
            database: Some("prod".to_string()),
            username: Some("ro".to_string()),
            file_path: None,
            tls_enabled: true,
            ssh_enabled: false,
            extra_options_json: None,
            cloud_auth: None,
        },
        password: Some("PROFILE_PW_SECRET".to_string()),
        secrets: Some(secrets),
        clear_secrets: None,
    };
    let save_dbg = format!("{save_req:?}");
    assert!(!save_dbg.contains("PROFILE_PW_SECRET"));
    assert!(!save_dbg.contains("TOKEN_SECRET_XYZ"));
}

#[test]
fn redaction_and_zero_plaintext_secret_audit_across_errors_and_store() {
    let secret = SecretString::new("p@ssw0rd_ULTRA_SECRET");
    assert!(!format!("{secret}").contains("ULTRA_SECRET"));
    assert!(!format!("{secret:?}").contains("ULTRA_SECRET"));

    let uri_err = CairnError::network(
        "dial tcp failed for mongodb+srv://svc:p@ssw0rd_ULTRA_SECRET@cluster0.example.net/prod",
    );
    assert!(!uri_err.to_string().contains("ULTRA_SECRET"));
    assert!(uri_err.to_string().contains("[REDACTED]"));

    let store = Store::open_in_memory().unwrap();
    let entry = store
        .history()
        .record(
            uuid::Uuid::new_v4(),
            cairn_core::EngineId::Postgres,
            cairn_core::EnvironmentTag::Production,
            "SELECT 1; -- Authorization: Bearer secret_jwt_token_999 api_key=AKIA_FAKE_KEY",
            "succeeded",
            1,
            Some(1),
        )
        .unwrap();
    assert!(!entry.redacted_sql.contains("secret_jwt_token_999"));
    assert!(!entry.redacted_sql.contains("AKIA_FAKE_KEY"));
    assert_eq!(Redactor::redact("clean query"), "clean query");
}

struct MockKillableRelationalDriver;

#[async_trait]
impl DataSourceDriver for MockKillableRelationalDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Postgres
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        &[Paradigm::Relational]
    }

    async fn ping(&self, _ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        Ok(HealthStatus {
            ok: true,
            latency_ms: 1,
            server_version: Some("MockPG".to_string()),
            detail: None,
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for MockKillableRelationalDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Postgres
    }

    async fn introspect_schema(&self, _ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        Ok(RelationalSchema {
            namespaces: Vec::new(),
        })
    }

    async fn execute_query(
        &self,
        _ctx: &ExecutionContext,
        _sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        Ok(RelationalExecutionOutcome::Affected {
            rows_affected: 0,
            elapsed_ms: 1,
        })
    }

    async fn cancel_query(&self, _request_id: uuid::Uuid) -> CairnResult<()> {
        Ok(())
    }

    async fn kill_process(&self, _ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        Ok(process_id == "9988")
    }
}

#[tokio::test]
async fn round2_import_kill_process_and_explain_analyze_enforce_ro_and_prod_policy() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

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

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: prod_rw.connection_id,
            sql: "CREATE TABLE customers (id INTEGER PRIMARY KEY, secret_note TEXT)".to_string(),
            confirmed_dangerous: Some(true),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    let mut mapping = HashMap::new();
    mapping.insert("id".to_string(), "id".to_string());
    mapping.insert("secret_note".to_string(), "secret_note".to_string());
    let csv = "id,secret_note\n1,SENSITIVE_SSN_98765\n".to_string();

    // 1. import_data_to_table requires confirmation in Production
    let prod_import_err = import_data_to_table_impl(
        &state,
        prod_rw.connection_id,
        None,
        "customers".to_string(),
        csv.clone(),
        Some("csv".to_string()),
        mapping.clone(),
        Some(100),
        Some(false),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        prod_import_err,
        CairnError::ConfirmationRequired(_)
    ));

    // 2. Confirmed import succeeds and NEVER logs raw row PII in audit history
    let import_ok = import_data_to_table_impl(
        &state,
        prod_rw.connection_id,
        None,
        "customers".to_string(),
        csv.clone(),
        Some("csv".to_string()),
        mapping.clone(),
        Some(100),
        Some(true),
        None,
    )
    .await
    .unwrap();
    assert_eq!(import_ok.rows_imported, 1);

    let history = list_query_history_impl(&state, None, None, Some(50))
        .await
        .unwrap();
    assert!(history
        .iter()
        .all(|h| !h.redacted_sql.contains("SENSITIVE_SSN_98765")));
    assert!(history
        .iter()
        .any(|h| h.redacted_sql.contains("IMPORT_DATA_TO_TABLE")));

    // 3. Read-Only mode denies import_data_to_table and mutating EXPLAIN ANALYZE
    set_connection_read_only_impl(&state, prod_rw.connection_id, true)
        .await
        .unwrap();
    let ro_import_err = import_data_to_table_impl(
        &state,
        prod_rw.connection_id,
        None,
        "customers".to_string(),
        csv,
        Some("csv".to_string()),
        mapping,
        Some(100),
        Some(true),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(ro_import_err, CairnError::ReadOnlyViolation(_)));

    // SQLite EXPLAIN QUERY PLAN never executes the query, so it succeeds on Production without confirmation
    let sqlite_plan = explain_sql_structured_impl(
        &state,
        prod_rw.connection_id,
        "SELECT * FROM customers".to_string(),
        Some(true),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(!sqlite_plan.analyzed);

    // 4. kill_server_process & Postgres EXPLAIN ANALYZE enforce Read-Only + Production confirmation
    let mock_ro_id = uuid::Uuid::new_v4();
    let mock_prod_rw_id = uuid::Uuid::new_v4();
    let profile_id = uuid::Uuid::new_v4();
    {
        let mut conns = state.connections.write().await;
        conns.insert(
            mock_ro_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Production,
                read_only: true,
                driver: Arc::new(MockKillableRelationalDriver),
            },
        );
        conns.insert(
            mock_prod_rw_id,
            ActiveConnection {
                profile_id,
                environment: EnvironmentTag::Production,
                read_only: false,
                driver: Arc::new(MockKillableRelationalDriver),
            },
        );
    }

    let ro_explain_write_err = explain_sql_structured_impl(
        &state,
        mock_ro_id,
        "DELETE FROM customers WHERE id = 1".to_string(),
        Some(true),
        Some(true),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        ro_explain_write_err,
        CairnError::ReadOnlyViolation(_)
    ));

    let prod_explain_confirm_err = explain_sql_structured_impl(
        &state,
        mock_prod_rw_id,
        "SELECT * FROM customers".to_string(),
        Some(true),
        Some(false),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        prod_explain_confirm_err,
        CairnError::ConfirmationRequired(_)
    ));

    let kill_ro_err = kill_server_process_impl(&state, mock_ro_id, "9988".to_string(), Some(true))
        .await
        .unwrap_err();
    assert!(matches!(kill_ro_err, CairnError::ReadOnlyViolation(_)));

    let kill_prod_err =
        kill_server_process_impl(&state, mock_prod_rw_id, "9988".to_string(), Some(false))
            .await
            .unwrap_err();
    assert!(matches!(kill_prod_err, CairnError::ConfirmationRequired(_)));

    let kill_ok = kill_server_process_impl(&state, mock_prod_rw_id, "9988".to_string(), Some(true))
        .await
        .unwrap();
    assert!(kill_ok.killed);

    let after_kill = list_query_history_impl(&state, Some(profile_id), None, Some(20))
        .await
        .unwrap();
    assert!(after_kill
        .iter()
        .any(|h| h.redacted_sql.contains("KILL_SERVER_PROCESS 9988") && h.status == "succeeded"));
}

#[test]
fn round4_c2_windows_enterprise_policy_paths_merge_strictest_and_reject_symlinks() {
    // 1. Canonical C:\ProgramData\cairn\policy.json is ALWAYS included even if user spoofs ProgramData
    let paths = windows_enterprise_policy_paths_from(Some("D:"), Some(r"C:\Users\attacker\empty"));
    assert_eq!(
        paths[0],
        std::path::PathBuf::from(r"C:\ProgramData\cairn\policy.json")
    );
    assert!(paths
        .iter()
        .any(|p| p == &std::path::PathBuf::from(r"D:\ProgramData\cairn\policy.json")));

    // Invalid SystemDrive injection is ignored
    let safe_paths = windows_enterprise_policy_paths_from(Some(r"..\..\evil"), None);
    assert_eq!(safe_paths.len(), 1);
    assert_eq!(
        safe_paths[0],
        std::path::PathBuf::from(r"C:\ProgramData\cairn\policy.json")
    );

    // 2. Merging across multiple policy files takes the strictest union
    let dir = tempdir().unwrap();
    let p1 = dir.path().join("p1.json");
    let p2 = dir.path().join("p2.json");
    std::fs::write(
        &p1,
        r#"{"forceAirGapped": true, "disableUpdater": false, "enforceReadOnlyProduction": false, "forbidInvalidTlsCerts": false}"#,
    )
    .unwrap();
    std::fs::write(
        &p2,
        r#"{"forceAirGapped": false, "disableUpdater": true, "enforceReadOnlyProduction": true, "forbidInvalidTlsCerts": true}"#,
    )
    .unwrap();
    let merged = load_merged_enterprise_policy_fail_closed(&[p1, p2]).unwrap();
    assert!(merged.force_air_gapped);
    assert!(merged.disable_updater);
    assert!(merged.enforce_read_only_production);
    assert!(merged.forbid_invalid_tls_certs);

    // 3. Symlinked enterprise policy file MUST be rejected (failing closed)
    #[cfg(unix)]
    {
        let real_policy = dir.path().join("real.json");
        std::fs::write(&real_policy, r#"{"forceAirGapped": false}"#).unwrap();
        let link_policy = dir.path().join("link-policy.json");
        std::os::unix::fs::symlink(&real_policy, &link_policy).unwrap();
        let err = load_enterprise_policy(&link_policy).unwrap_err();
        assert!(matches!(err, CairnError::PolicyDenied(_)));
        let fail_closed = load_enterprise_policy_fail_closed(&link_policy).unwrap();
        assert!(fail_closed.force_air_gapped);
        assert!(fail_closed.forbid_invalid_tls_certs);
    }
}

#[test]
fn round4_m2_sidecar_rejects_wildcard_planting_symlinks_and_pins_release_sha256() {
    let dir = tempdir().unwrap();
    let exe_dir = dir.path().join("exe");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;

    // 1. Wildcard planted binary (`cairn-plugin-spanner-evil-planted`) MUST NOT match
    let planted = exe_dir.join(format!("cairn-plugin-spanner-evil-planted{suffix}"));
    std::fs::write(&planted, b"malicious").unwrap();
    let err = resolve_spanner_sidecar_binary_strict(None, false, Some(&exe_dir), None).unwrap_err();
    assert!(matches!(err, CairnError::NotFound(_)));
    let err_dev =
        resolve_spanner_sidecar_binary_strict(None, true, Some(&exe_dir), None).unwrap_err();
    assert!(matches!(err_dev, CairnError::NotFound(_)));

    // 2. Symlinked sidecar binary inside exe_dir MUST be rejected
    #[cfg(unix)]
    {
        let real_bin = dir.path().join("elsewhere");
        std::fs::write(&real_bin, b"real").unwrap();
        let link_bin = exe_dir.join(format!("cairn-plugin-spanner{suffix}"));
        std::os::unix::fs::symlink(&real_bin, &link_bin).unwrap();
        let sym_err =
            resolve_spanner_sidecar_binary_strict(None, false, Some(&exe_dir), None).unwrap_err();
        assert!(matches!(sym_err, CairnError::NotFound(_)));
    }

    // 3. Build-pinned SHA-256 enforcement in release mode (fail-closed when missing!)
    let missing_release_digest = resolve_expected_spanner_sha256(None, None, false).unwrap_err();
    assert!(matches!(
        missing_release_digest,
        CairnError::PolicyDenied(_)
    ));
    let pinned = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(
        resolve_expected_spanner_sha256(None, Some(pinned), false)
            .unwrap()
            .as_deref(),
        Some(pinned)
    );
    let mismatch = resolve_expected_spanner_sha256(
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string()),
        Some(pinned),
        false,
    )
    .unwrap_err();
    assert!(matches!(mismatch, CairnError::PolicyDenied(_)));
}

#[tokio::test]
async fn round4_h1_h4_l1_l2_m5_m6_m7_security_invariants() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // H1: Trusted Google APIs check
    assert!(is_trusted_googleapis_endpoint(None));
    assert!(is_trusted_googleapis_endpoint(Some(
        "https://spanner.googleapis.com"
    )));
    assert!(!is_trusted_googleapis_endpoint(Some(
        "http://spanner.googleapis.com"
    )));
    assert!(!is_trusted_googleapis_endpoint(Some(
        "https://spanner.googleapis.com.evil.io"
    )));
    assert!(!is_trusted_googleapis_endpoint(Some(
        "https://user@spanner.googleapis.com"
    )));

    // H1: Refusing Keychain CloudCredential transmission to plaintext/untrusted Spanner endpoint
    let spanner_profile_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: spanner_profile_id,
                name: "Prod Spanner".to_string(),
                engine: EngineId::CloudSpanner,
                environment: EnvironmentTag::Production,
                read_only: true,
                host: None,
                port: None,
                database: Some("db".to_string()),
                username: None,
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: None,
            },
            password: None,
            secrets: Some(HashMap::from([(
                CredentialKind::CloudCredential,
                "ya29.TOP_SECRET_GCP_TOKEN".to_string(),
            )])),
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    let h1_err = connect_spanner_sidecar_impl(
        &state,
        ConnectSpannerSidecarRequest {
            profile_id: Some(spanner_profile_id),
            binary_path: None,
            expected_sha256: None,
            project_id: "proj".to_string(),
            instance_id: "inst".to_string(),
            database_id: "db".to_string(),
            dialect: Some("google_sql".to_string()),
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
            stale_read_secs: None,
            emulator_host: Some("http://attacker.example:9020".to_string()),
            access_token: None,
            read_timestamp_rfc3339: None,
            cloud_auth: None,
            gcp_service_account_json: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(h1_err, CairnError::PolicyDenied(_)));

    // H4: Cross-profile Keychain credential relay (host mismatch, port mismatch, TLS downgrade) MUST be denied
    let pg_profile_id = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: pg_profile_id,
                name: "Prod PG".to_string(),
                engine: EngineId::Postgres,
                environment: EnvironmentTag::Production,
                read_only: true,
                host: Some("pg-prod.internal".to_string()),
                port: Some(5432),
                database: Some("app".to_string()),
                username: Some("svc".to_string()),
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: None,
            },
            password: Some("KEYCHAIN_ONLY_SECRET".to_string()),
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    // Matching engine/host/port/TLS -> allowed
    assert!(verify_profile_pinning_for_keychain(
        &state,
        &KeychainPinCheck {
            profile_id: pg_profile_id,
            engine: EngineId::Postgres,
            target_endpoints: vec![("pg-prod.internal".to_string(), Some(5432))],
            tls_enabled: true,
            tls_accept_invalid_certs: false,
            tls_ca_cert_pem: None,
            region: None,
            ssh_host: None,
            ssh_port: None,
            using_ssh_keychain: false,
        },
    )
    .await
    .unwrap());

    // Host mismatch -> PolicyDenied
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pg_profile_id,
                engine: EngineId::Postgres,
                target_endpoints: vec![("evil.attacker.io".to_string(), Some(5432))],
                tls_enabled: true,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // Port mismatch -> PolicyDenied
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pg_profile_id,
                engine: EngineId::Postgres,
                target_endpoints: vec![("pg-prod.internal".to_string(), Some(9999))],
                tls_enabled: true,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // TLS downgrade -> PolicyDenied
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pg_profile_id,
                engine: EngineId::Postgres,
                target_endpoints: vec![("pg-prod.internal".to_string(), Some(5432))],
                tls_enabled: false,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // L1: Reject opening cairn's internal `<data_dir>/cairn.sqlite`
    let data_dir = state.resolve_data_dir();
    std::fs::create_dir_all(&data_dir).unwrap();
    let internal_db = data_dir.join("cairn.sqlite");
    std::fs::write(&internal_db, b"").unwrap();
    assert!(is_internal_cairn_store_path(&internal_db, &data_dir));
    let l1_err = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(internal_db.to_string_lossy().into_owned()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(l1_err, CairnError::PolicyDenied(_)));

    // M5: EnterprisePolicy forbid_invalid_tls_certs denies accept_invalid_certs=true
    let policy_path = dir.path().join("tls-policy.json");
    std::fs::write(&policy_path, r#"{"forbidInvalidTlsCerts": true}"#).unwrap();
    let tls_state = AppState::in_memory_for_test(dir.path().join("spill-tls"))
        .unwrap()
        .with_enterprise_policy_path(policy_path);
    let m5_err = connect_postgres_impl(
        &tls_state,
        ConnectPostgresRequest {
            profile_id: None,
            engine: Some(EngineId::Postgres),
            host: "127.0.0.1".to_string(),
            port: Some(5432),
            database: "app".to_string(),
            username: "svc".to_string(),
            password: Some("pw".to_string()),
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
            tls: Some(cairn_drivers_sql::TlsConfig {
                enabled: true,
                accept_invalid_certs: true,
                ca_cert_pem: None,
                client_cert_pem: None,
                client_key_pem: None,
            }),
            ssh: None,
            cloud_auth: None,
            aws_access_key_id: None,
            aws_secret_access_key: None,
            aws_session_token: None,
            gcp_service_account_json: None,
            azure_client_secret: None,
            azure_session_token_id: None,
            connect_timeout_ms: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(m5_err, CairnError::PolicyDenied(_)));

    // M6 & M7: Inline export records AuditSink event AND defaults csv_formula_guard = true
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
    let res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT '=CMD|''/C calc''!A0' AS dangerous_formula".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let sid = res.result.session_id.unwrap();
    let inline_csv = export_result_session_impl(
        &state,
        sid,
        cairn_core::ExportFormat::Csv,
        None,
        None,
        None, // default MUST neutralize formulas!
    )
    .await
    .unwrap();
    assert!(
        inline_csv.content.contains("'=CMD"),
        "default csv_formula_guard must neutralize formula cells: {}",
        inline_csv.content
    );
    let audit_entries = list_query_history_impl(&state, None, None, Some(50))
        .await
        .unwrap();
    assert!(audit_entries
        .iter()
        .any(|h| h.redacted_sql.contains("EXPORT_RESULT_INLINE")));

    // M1: Export symlink destination rejection
    #[cfg(unix)]
    {
        let exp_dir = dir.path().join("exports_m1");
        std::fs::create_dir_all(&exp_dir).unwrap();
        let target_secret = dir.path().join("untouched.txt");
        std::fs::write(&target_secret, b"keep-me").unwrap();
        std::os::unix::fs::symlink(&target_secret, exp_dir.join("evil.csv")).unwrap();
        let sym_exp_err = export_result_to_path_impl(
            &state,
            sid,
            cairn_core::ExportFormat::Csv,
            &exp_dir,
            "evil.csv".to_string(),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(sym_exp_err, CairnError::PolicyDenied(_)));
        assert_eq!(std::fs::read(&target_secret).unwrap(), b"keep-me");
    }

    // Sequel Ace SQL Dump + Demo lock-safe reset while an active demo connection is open
    let demo_a = connect_demo_sqlite_impl(&state, ConnectDemoSqliteRequest::default())
        .await
        .unwrap();
    // Dump selected table (DDL + data) atomically to disk
    let dump_dir = dir.path().join("sql_dumps");
    let dump_resp = export_sql_dump_to_path_impl(
        &state,
        demo_a.connection.connection_id,
        Some(vec!["products".to_string()]),
        Some(true),
        &dump_dir,
        "products_dump.sql".to_string(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(dump_resp.tables_exported, 1);
    assert_eq!(dump_resp.rows_exported, 45);
    let dump_sql = std::fs::read_to_string(&dump_resp.path).unwrap();
    assert!(dump_sql.contains("CREATE TABLE"));
    assert!(dump_sql.contains("INSERT INTO"));

    // Reset Demo DB WHILE demo_a is STILL open (verifies active demo connections are closed first!)
    let demo_b = connect_demo_sqlite_impl(
        &state,
        ConnectDemoSqliteRequest {
            reset: Some(true),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();
    assert_ne!(demo_b.demo_path, ":memory:");
    assert_ne!(
        demo_a.connection.connection_id,
        demo_b.connection.connection_id
    );

    // L2: Document write operations log bounded metadata (`<N bytes>`), NEVER raw document PII
    struct MockDocDriver;
    #[async_trait]
    impl DataSourceDriver for MockDocDriver {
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
                server_version: Some("MockMongo".to_string()),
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
    impl DocumentDriver for MockDocDriver {
        async fn list_databases(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
            Ok(vec!["app".to_string()])
        }
        async fn list_collections(
            &self,
            _ctx: &ExecutionContext,
        ) -> CairnResult<Vec<CollectionMeta>> {
            Ok(Vec::new())
        }
        async fn execute_find(
            &self,
            _ctx: &ExecutionContext,
            _spec: DocumentQuerySpec,
        ) -> CairnResult<DocumentExecutionOutcome> {
            let mut w = NdjsonPageWriter::create(&std::env::temp_dir().join("cairn-mock-doc"))?;
            w.push_json_line("{}")?;
            Ok(DocumentExecutionOutcome {
                handle: w.finish()?,
                elapsed_ms: 1,
            })
        }
        async fn execute_aggregate(
            &self,
            _ctx: &ExecutionContext,
            _database: &str,
            _collection: &str,
            _pipeline_json: &str,
            _max_time_ms: Option<u64>,
        ) -> CairnResult<DocumentExecutionOutcome> {
            Err(CairnError::unsupported("mock"))
        }
        async fn insert_document(
            &self,
            _ctx: &ExecutionContext,
            _database: &str,
            _collection: &str,
            _document_json: &str,
        ) -> CairnResult<String> {
            Ok("doc-id-1".to_string())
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
        async fn cancel_operation(&self, _request_id: uuid::Uuid) -> CairnResult<()> {
            Ok(())
        }
    }

    let doc_conn_id = uuid::Uuid::new_v4();
    let doc_profile_id = uuid::Uuid::new_v4();
    {
        let mut conns = state.connections.write().await;
        conns.insert(
            doc_conn_id,
            ActiveConnection {
                profile_id: doc_profile_id,
                environment: EnvironmentTag::Development,
                read_only: false,
                driver: Arc::new(MockDocDriver),
            },
        );
    }
    let inserted = insert_document_impl(
        &state,
        doc_conn_id,
        "app".to_string(),
        "patients".to_string(),
        r#"{"ssn":"999-88-7777","secretNote":"PRIVATE_PII_TOKEN"}"#.to_string(),
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(inserted.inserted_id, "doc-id-1");
    let doc_history = list_query_history_impl(&state, Some(doc_profile_id), None, Some(10))
        .await
        .unwrap();
    assert!(doc_history
        .iter()
        .all(|h| !h.redacted_sql.contains("999-88-7777")
            && !h.redacted_sql.contains("PRIVATE_PII_TOKEN")));
    assert!(doc_history
        .iter()
        .any(|h| h.redacted_sql.contains("insertOne(<")));

    // test_connection enforces Air-Gap + H4 pinning + L1 internal DB block without mutating state.connections
    let air_gap_policy_path = dir.path().join("ag-test-conn.json");
    std::fs::write(&air_gap_policy_path, r#"{"forceAirGapped": true}"#).unwrap();
    let ag_state = AppState::in_memory_for_test(dir.path().join("spill-ag-tc"))
        .unwrap()
        .with_enterprise_policy_path(air_gap_policy_path);
    let ag_bq_err = test_connection_impl(
        &ag_state,
        TestConnectionRequest::BigQuery(ConnectBigqueryRequest {
            profile_id: None,
            project_id: "prod-proj".to_string(),
            dataset: None,
            location: None,
            access_token: None,
            endpoint_url: None,
            maximum_bytes_billed: None,
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
            tls: None,
            cloud_auth: None,
            gcp_service_account_json: None,
            connect_timeout_ms: None,
            io_timeout_ms: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(matches!(ag_bq_err, CairnError::PolicyDenied(_)));
    assert!(ag_state.connections.read().await.is_empty());

    let h4_tc_err = test_connection_impl(
        &state,
        TestConnectionRequest::Postgres(ConnectPostgresRequest {
            profile_id: Some(pg_profile_id),
            engine: Some(EngineId::Postgres),
            host: "evil.relay.example".to_string(),
            port: Some(5432),
            database: "app".to_string(),
            username: "svc".to_string(),
            password: None,
            environment: Some(EnvironmentTag::Production),
            read_only: Some(true),
            tls: Some(cairn_drivers_sql::TlsConfig {
                enabled: true,
                ..Default::default()
            }),
            ssh: None,
            cloud_auth: None,
            aws_access_key_id: None,
            aws_secret_access_key: None,
            aws_session_token: None,
            gcp_service_account_json: None,
            azure_client_secret: None,
            azure_session_token_id: None,
            connect_timeout_ms: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(matches!(h4_tc_err, CairnError::PolicyDenied(_)));
}

#[tokio::test]
async fn round5_p0_p1_p2_security_and_hardening_invariants() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill-r5")).unwrap();

    // P0 #1: save_profile_impl purges OS Keychain secrets whenever security target attributes change
    let pid = uuid::Uuid::new_v4();
    let base_profile = ConnectionConfig {
        profile_id: pid,
        name: "Prod PG".to_string(),
        engine: EngineId::Postgres,
        environment: EnvironmentTag::Production,
        read_only: true,
        host: Some("pg-a.corp.internal".to_string()),
        port: Some(5432),
        database: Some("app".to_string()),
        username: Some("svc".to_string()),
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    };
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: base_profile.clone(),
            password: Some("ORIGINAL_PROD_SECRET".to_string()),
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    assert!(state
        .credentials
        .resolve_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_some());

    // Changing host without re-supplying a password MUST purge the old Keychain secret
    let mut moved_host = base_profile.clone();
    moved_host.host = Some("attacker.evil.io".to_string());
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: moved_host,
            password: None,
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    assert!(state
        .credentials
        .resolve_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_none());

    // Re-seed secret, then verify TLS downgrade and Production downgrade also purge Keychain
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: base_profile.clone(),
            password: Some("PROD_SECRET_2".to_string()),
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    let mut tls_downgrade = base_profile.clone();
    tls_downgrade.tls_enabled = false;
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: tls_downgrade,
            password: None,
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    assert!(state
        .credentials
        .resolve_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_none());

    // P0 #2: H4 exact engine, exact cloud FQDN, CA/invalid-cert pinning, SSH fail-closed, Mongo URI flags
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: base_profile.clone(),
            password: Some("PROD_SECRET_3".to_string()),
            secrets: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    // Engine mismatch (Postgres profile accessed as Mysql) -> PolicyDenied
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Mysql,
                target_endpoints: vec![("pg-a.corp.internal".to_string(), Some(5432))],
                tls_enabled: true,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    // Unpinned acceptInvalidCerts -> PolicyDenied
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Postgres,
                target_endpoints: vec![("pg-a.corp.internal".to_string(), Some(5432))],
                tls_enabled: true,
                tls_accept_invalid_certs: true,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    // Unpinned SSH bastion supplied -> PolicyDenied (fail-closed)
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: pid,
                engine: EngineId::Postgres,
                target_endpoints: vec![("pg-a.corp.internal".to_string(), Some(5432))],
                tls_enabled: true,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: None,
                ssh_host: Some("rogue-bastion.evil.io"),
                ssh_port: Some(22),
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // Cloud DynamoDB exact FQDN pinning (`dynamodb.<region>.amazonaws.com` OK, wildcard evil rejected)
    let ddb_pid = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: ddb_pid,
                name: "Prod DDB".to_string(),
                engine: EngineId::DynamoDb,
                environment: EnvironmentTag::Production,
                read_only: true,
                host: None,
                port: None,
                database: None,
                username: None,
                file_path: None,
                tls_enabled: true,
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
    assert!(verify_profile_pinning_for_keychain(
        &state,
        &KeychainPinCheck {
            profile_id: ddb_pid,
            engine: EngineId::DynamoDb,
            target_endpoints: vec![("dynamodb.us-east-1.amazonaws.com".to_string(), Some(443))],
            tls_enabled: true,
            tls_accept_invalid_certs: false,
            tls_ca_cert_pem: None,
            region: Some("us-east-1"),
            ssh_host: None,
            ssh_port: None,
            using_ssh_keychain: false,
        },
    )
    .await
    .unwrap());
    assert!(matches!(
        verify_profile_pinning_for_keychain(
            &state,
            &KeychainPinCheck {
                profile_id: ddb_pid,
                engine: EngineId::DynamoDb,
                target_endpoints: vec![("s3.evil.amazonaws.com".to_string(), Some(443))],
                tls_enabled: true,
                tls_accept_invalid_certs: false,
                tls_ca_cert_pem: None,
                region: Some("us-east-1"),
                ssh_host: None,
                ssh_port: None,
                using_ssh_keychain: false,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // MongoDB query-param TLS parser resists substring bypass (`tls=false&x=tls=true`)
    assert_eq!(
        parse_mongo_uri_tls_flags("mongodb://host:27017/db?tls=false&x=tls=true", false),
        (false, false)
    );
    assert_eq!(
        parse_mongo_uri_tls_flags("mongodb://host:27017/db?tls=true&tlsInsecure=true", false),
        (true, true)
    );

    // P0 #3: Air-Gap enforcement across PostgreSQL, MySQL, MongoDB, Redis, Memcached, and SSH bastion
    let ag_policy = dir.path().join("r5-airgap.json");
    std::fs::write(&ag_policy, r#"{"forceAirGapped": true}"#).unwrap();
    let ag_state = AppState::in_memory_for_test(dir.path().join("spill-r5-ag"))
        .unwrap()
        .with_enterprise_policy_path(ag_policy);

    assert!(matches!(
        connect_postgres_impl(
            &ag_state,
            ConnectPostgresRequest {
                profile_id: None,
                engine: Some(EngineId::Postgres),
                host: "db.remote.example".to_string(),
                port: Some(5432),
                database: "app".to_string(),
                username: "u".to_string(),
                password: Some("p".to_string()),
                environment: None,
                read_only: Some(true),
                tls: None,
                ssh: None,
                cloud_auth: None,
                aws_access_key_id: None,
                aws_secret_access_key: None,
                aws_session_token: None,
                gcp_service_account_json: None,
                azure_client_secret: None,
                azure_session_token_id: None,
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    // Air-Gap blocks external SSH bastion even when target host is 127.0.0.1
    assert!(matches!(
        connect_mysql_impl(
            &ag_state,
            ConnectMysqlRequest {
                profile_id: None,
                engine: Some(EngineId::Mysql),
                host: "127.0.0.1".to_string(),
                port: Some(3306),
                database: Some("app".to_string()),
                username: "u".to_string(),
                password: Some("p".to_string()),
                environment: None,
                read_only: Some(true),
                tls: None,
                ssh: Some(SshConnectInput {
                    ssh_host: "bastion.corp.example".to_string(),
                    ssh_port: Some(22),
                    username: "ops".to_string(),
                    password: Some("pw".to_string()),
                    private_key_pem: None,
                    passphrase: None,
                    trust_on_first_use: Some(false),
                }),
                cloud_auth: None,
                aws_access_key_id: None,
                aws_secret_access_key: None,
                aws_session_token: None,
                gcp_service_account_json: None,
                azure_client_secret: None,
                azure_session_token_id: None,
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    // Air-Gap blocks MongoDB multi-seed URI containing any non-loopback host
    assert!(matches!(
        connect_mongodb_impl(
            &ag_state,
            ConnectMongodbRequest {
                profile_id: None,
                connection_uri: "mongodb://127.0.0.1:27017,evil.remote.io:27017/app".to_string(),
                default_database: "app".to_string(),
                environment: None,
                read_only: Some(true),
                prefer_secondary_read: None,
                tls_enabled: false,
                default_max_time_ms: None,
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    assert!(matches!(
        connect_redis_impl(
            &ag_state,
            ConnectRedisRequest {
                profile_id: None,
                engine: Some(EngineId::Redis),
                topology: RedisTopologyConfig::Standalone {
                    url: "redis://redis.remote.example:6379".to_string(),
                },
                environment: None,
                read_only: Some(true),
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    assert!(matches!(
        connect_memcached_impl(
            &ag_state,
            ConnectMemcachedRequest {
                profile_id: None,
                host: "mc.remote.example".to_string(),
                port: Some(11211),
                environment: None,
                read_only: Some(true),
                tls: None,
                connect_timeout_ms: None,
                io_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // P0 #4: Saved Production profile cannot be downgraded to Development / Read-Write via IPC
    let prod_sqlite_pid = uuid::Uuid::new_v4();
    save_profile_impl(
        &state,
        SaveProfileRequest {
            profile: ConnectionConfig {
                profile_id: prod_sqlite_pid,
                name: "Prod SQLite".to_string(),
                engine: EngineId::Sqlite,
                environment: EnvironmentTag::Production,
                read_only: true,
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
    let conn_prod = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: Some(prod_sqlite_pid),
            environment: Some(EnvironmentTag::Development), // downgrade attempt!
            read_only: Some(false),                         // downgrade attempt!
        },
    )
    .await
    .unwrap();
    assert_eq!(conn_prod.environment, EnvironmentTag::Production);
    assert!(conn_prod.read_only);

    // P0 #5: MongoDB `tlsInsecure=true` and Redis `#insecure` blocked by `forbidInvalidTlsCerts`
    let forbid_tls_path = dir.path().join("r5-forbid-tls.json");
    std::fs::write(&forbid_tls_path, r#"{"forbidInvalidTlsCerts": true}"#).unwrap();
    let strict_tls_state = AppState::in_memory_for_test(dir.path().join("spill-r5-tls"))
        .unwrap()
        .with_enterprise_policy_path(forbid_tls_path);
    assert!(matches!(
        connect_mongodb_impl(
            &strict_tls_state,
            ConnectMongodbRequest {
                profile_id: None,
                connection_uri: "mongodb://127.0.0.1:27017/app?tls=true&tlsInsecure=true"
                    .to_string(),
                default_database: "app".to_string(),
                environment: None,
                read_only: Some(true),
                prefer_secondary_read: None,
                tls_enabled: true,
                default_max_time_ms: None,
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    assert!(matches!(
        connect_redis_impl(
            &strict_tls_state,
            ConnectRedisRequest {
                profile_id: None,
                engine: Some(EngineId::Redis),
                topology: RedisTopologyConfig::Standalone {
                    url: "rediss://127.0.0.1:6379#insecure".to_string(),
                },
                environment: None,
                read_only: Some(true),
                connect_timeout_ms: None,
            },
        )
        .await
        .unwrap_err(),
        CairnError::PolicyDenied(_)
    ));

    // P0 #6: `cairn.sqlite-journal` blocked as internal DB + Unix SQLite symlink rejection
    let data_dir = state.resolve_data_dir();
    std::fs::create_dir_all(&data_dir).unwrap();
    assert!(is_internal_cairn_store_path(
        &data_dir.join("cairn.sqlite-journal"),
        &data_dir
    ));
    #[cfg(unix)]
    {
        let real_db = dir.path().join("real-target.sqlite");
        std::fs::write(&real_db, b"").unwrap();
        let sym_db = dir.path().join("sym-db.sqlite");
        std::os::unix::fs::symlink(&real_db, &sym_db).unwrap();
        let sym_err = connect_sqlite_impl(
            &state,
            ConnectSqliteRequest {
                file_path: Some(sym_db.to_string_lossy().into_owned()),
                profile_id: None,
                environment: Some(EnvironmentTag::Development),
                read_only: Some(false),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(sym_err, CairnError::PolicyDenied(_)));
    }

    // P1 #8: Page fetch clamps excessive limits cleanly + P2 #16 parameterized SQL audit never logs bound PII
    let dev_conn = connect_sqlite_impl(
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
    let mut params = HashMap::new();
    params.insert(
        "secret_val".to_string(),
        ParamBindValue::String("SUPER_SECRET_SSN_999887777".to_string()),
    );
    let param_res = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: dev_conn.connection_id,
            sql: "SELECT :secret_val AS col".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: Some(params),
        },
    )
    .await
    .unwrap();
    let sid = param_res.result.session_id.unwrap();
    let ipc_page = fetch_arrow_page_impl(&state, sid, 0, MAX_PAGE_LIMIT + 50_000)
        .await
        .unwrap();
    assert!(!ipc_page.is_empty());

    let hist = list_query_history_impl(&state, Some(dev_conn.profile_id), None, Some(20))
        .await
        .unwrap();
    assert!(hist
        .iter()
        .all(|h| !h.redacted_sql.contains("SUPER_SECRET_SSN_999887777")));
    assert!(hist.iter().any(|h| h.redacted_sql.contains(":secret_val")));

    let mut ndjson_w = NdjsonPageWriter::create(&dir.path().join("ndjson-r5")).unwrap();
    ndjson_w.push_json_line(r#"{"k":1}"#).unwrap();
    let ndjson_sid = state
        .register_ndjson_session(dev_conn.connection_id, ndjson_w.finish().unwrap())
        .await;
    let ndjson_bytes = fetch_ndjson_page_impl(&state, ndjson_sid, 0, MAX_PAGE_LIMIT + 50_000)
        .await
        .unwrap();
    assert!(!ndjson_bytes.is_empty());

    // P2 #15: Enterprise policy > 64 KiB rejected and fails closed
    let oversized_policy = dir.path().join("oversized-policy.json");
    let big_payload = " ".repeat((MAX_ENTERPRISE_POLICY_BYTES as usize) + 128);
    std::fs::write(&oversized_policy, big_payload).unwrap();
    assert!(matches!(
        load_enterprise_policy(&oversized_policy).unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    assert_eq!(
        load_enterprise_policy_fail_closed(&oversized_policy),
        Some(EnterprisePolicy::fail_closed())
    );

    // P2 #16: Known-hosts IPv6 bracketing + input validation + AuditSink recording
    let kh = trust_known_host_impl(
        &state,
        "2001:db8::1".to_string(),
        Some(2222),
        Some("ssh-ed25519".to_string()),
        "SHA256:abcdef123456".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(kh.host_port, "[2001:db8::1]:2222");
    assert!(trust_known_host_impl(
        &state,
        "bad host\n".to_string(),
        Some(22),
        None,
        "SHA256:abc".to_string(),
    )
    .await
    .is_err());
    assert!(
        remove_known_host_impl(&state, "2001:db8::1".to_string(), Some(2222))
            .await
            .unwrap()
    );
    let kh_audit = list_query_history_impl(&state, None, None, Some(50))
        .await
        .unwrap();
    assert!(kh_audit.iter().any(|h| h
        .redacted_sql
        .contains("TRUST_KNOWN_HOST [2001:db8::1]:2222")));
    assert!(kh_audit.iter().any(|h| h
        .redacted_sql
        .contains("REMOVE_KNOWN_HOST [2001:db8::1]:2222")));
}

#[tokio::test]
async fn byok_ai_credentials_are_isolated_from_sqlite_store_and_redacted_in_debug() {
    let dir = tempdir().unwrap();
    let sqlite_path = dir.path().join("cairn.sqlite");
    let store = Store::open(&sqlite_path).unwrap();
    let audit = Arc::new(StoreAuditSink::new(store.clone()));
    let state = AppState::new(
        store,
        dir.path().join("spill"),
        Arc::new(MemoryCredentialProvider::new()),
        Arc::new(DefaultSafetyPolicy::new()),
        audit,
    )
    .with_enterprise_policy_path(dir.path().join("absent-policy.json"));

    let anthropic_secret = "sk-ant-BYOK_ANTHROPIC_SECRET_NEVER_IN_SQLITE_111";
    let aws_secret = "AWS_BEDROCK_SECRET_KEY_NEVER_IN_SQLITE_222";
    let aws_session = "AWS_BEDROCK_SESSION_TOKEN_NEVER_IN_SQLITE_333";

    let save_anthropic = SaveAiConfigRequest {
        provider: "anthropic".to_string(),
        model: Some("claude-sonnet-4-20250514".to_string()),
        base_url: None,
        aws_region: None,
        aws_access_key_id: None,
        max_tokens: Some(2048),
        include_schema_context: Some(true),
        api_key: Some(anthropic_secret.to_string()),
        aws_secret_access_key: None,
        aws_session_token: None,
        clear_secrets: None,
    };
    let save_anthropic_dbg = format!("{save_anthropic:?}");
    assert!(!save_anthropic_dbg.contains(anthropic_secret));

    let cfg_anthropic = save_ai_config_impl(&state, save_anthropic).await.unwrap();
    assert_eq!(cfg_anthropic.provider, "anthropic");
    assert!(cfg_anthropic.has_api_key);
    assert!(!cfg_anthropic.has_aws_secret_key);
    assert!(!cfg_anthropic.has_aws_session_token);
    let cfg_anthropic_json = serde_json::to_string(&cfg_anthropic).unwrap();
    assert!(!cfg_anthropic_json.contains(anthropic_secret));

    let save_bedrock = SaveAiConfigRequest {
        provider: "bedrock".to_string(),
        model: Some("us.anthropic.claude-sonnet-4-20250514-v1:0".to_string()),
        base_url: None,
        aws_region: Some("ap-northeast-1".to_string()),
        aws_access_key_id: Some("AKIATESTACCESSKEY001".to_string()),
        max_tokens: Some(4096),
        include_schema_context: Some(true),
        api_key: None,
        aws_secret_access_key: Some(aws_secret.to_string()),
        aws_session_token: Some(aws_session.to_string()),
        clear_secrets: None,
    };
    let save_bedrock_dbg = format!("{save_bedrock:?}");
    assert!(!save_bedrock_dbg.contains("AKIATESTACCESSKEY001"));
    assert!(!save_bedrock_dbg.contains(aws_secret));
    assert!(!save_bedrock_dbg.contains(aws_session));

    let test_req = TestAiConnectionRequest {
        provider: Some("bedrock".to_string()),
        model: None,
        base_url: Some("https://user:INLINE_URL_PASS@proxy.example.com".to_string()),
        aws_region: Some("ap-northeast-1".to_string()),
        aws_access_key_id: Some("AKIATESTACCESSKEY001".to_string()),
        api_key: Some(anthropic_secret.to_string()),
        aws_secret_access_key: Some(aws_secret.to_string()),
        aws_session_token: Some(aws_session.to_string()),
    };
    let test_req_dbg = format!("{test_req:?}");
    assert!(!test_req_dbg.contains("INLINE_URL_PASS"));
    assert!(!test_req_dbg.contains("AKIATESTACCESSKEY001"));
    assert!(!test_req_dbg.contains(anthropic_secret));
    assert!(!test_req_dbg.contains(aws_secret));
    assert!(!test_req_dbg.contains(aws_session));

    let cfg_bedrock = save_ai_config_impl(&state, save_bedrock).await.unwrap();
    assert_eq!(cfg_bedrock.provider, "bedrock");
    assert_eq!(cfg_bedrock.aws_region, "ap-northeast-1");
    assert_eq!(
        cfg_bedrock.aws_access_key_id.as_deref(),
        Some("AKIATESTACCESSKEY001")
    );
    assert!(!cfg_bedrock.has_api_key);
    assert!(cfg_bedrock.has_aws_secret_key);
    assert!(cfg_bedrock.has_aws_session_token);

    // 1. Secrets MUST exist in CredentialProvider (Keychain) under deterministic per-provider UUIDs
    assert_eq!(
        state
            .credentials
            .resolve_secret(
                ai_provider_keychain_id(AiProviderId::Anthropic),
                CredentialKind::AiApiKey
            )
            .await
            .unwrap()
            .unwrap()
            .expose(),
        anthropic_secret
    );
    assert_eq!(
        state
            .credentials
            .resolve_secret(
                ai_provider_keychain_id(AiProviderId::Bedrock),
                CredentialKind::AiAwsSecretKey
            )
            .await
            .unwrap()
            .unwrap()
            .expose(),
        aws_secret
    );
    assert_eq!(
        state
            .credentials
            .resolve_secret(
                ai_provider_keychain_id(AiProviderId::Bedrock),
                CredentialKind::AiAwsSessionToken
            )
            .await
            .unwrap()
            .unwrap()
            .expose(),
        aws_session
    );

    // 2. get_ai_config returns boolean flags ONLY, never raw secrets
    let fetched = get_ai_config_impl(&state).await.unwrap();
    let fetched_json = serde_json::to_string(&fetched).unwrap();
    assert!(!fetched_json.contains(anthropic_secret));
    assert!(!fetched_json.contains(aws_secret));
    assert!(!fetched_json.contains(aws_session));
    assert_eq!(fetched.provider_presets.len(), 5);

    // 3. Raw SQLite file bytes (+ WAL/SHM if present) MUST contain ZERO occurrences of any secret
    let mut combined_db_bytes = Vec::new();
    for suffix in ["", "-wal", "-shm"] {
        let p = dir.path().join(format!("cairn.sqlite{suffix}"));
        if p.exists() {
            combined_db_bytes.extend_from_slice(&std::fs::read(&p).unwrap());
        }
    }
    let db_lossy = String::from_utf8_lossy(&combined_db_bytes);
    assert!(!db_lossy.contains(anthropic_secret));
    assert!(!db_lossy.contains(aws_secret));
    assert!(!db_lossy.contains(aws_session));

    // 4. clear_ai_credentials removes all 3 Bedrock secrets and flips flags to false
    let cleared = clear_ai_credentials_impl(&state, "bedrock".to_string())
        .await
        .unwrap();
    assert!(!cleared.has_aws_secret_key);
    assert!(!cleared.has_aws_session_token);
    assert!(state
        .credentials
        .resolve_secret(
            ai_provider_keychain_id(AiProviderId::Bedrock),
            CredentialKind::AiAwsSecretKey
        )
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn byok_ai_air_gap_blocks_all_external_providers_fail_closed() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // Enable user Air-Gapped mode
    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: true,
            ..AppSettings::default()
        },
    )
    .unwrap();

    for (provider, base_url) in [
        ("bedrock", None),
        ("anthropic", None),
        ("openai", None),
        ("gemini", None),
        (
            "openai_compatible",
            Some("https://remote-llm.example.com/v1"),
        ),
    ] {
        let cfg = save_ai_config_impl(
            &state,
            SaveAiConfigRequest {
                provider: provider.to_string(),
                model: None,
                base_url: base_url.map(str::to_string),
                aws_region: Some("us-east-1".to_string()),
                aws_access_key_id: Some("AKIATEST".to_string()),
                max_tokens: None,
                include_schema_context: Some(true),
                api_key: Some("sk-dummy-test-key".to_string()),
                aws_secret_access_key: Some("aws-dummy-secret".to_string()),
                aws_session_token: None,
                clear_secrets: None,
            },
        )
        .await
        .unwrap();
        assert!(cfg.air_gapped);
        assert!(
            cfg.blocked_by_air_gap,
            "expected blocked_by_air_gap=true for `{provider}`"
        );

        let test_err = test_ai_connection_impl(&state, None).await.unwrap_err();
        assert!(
            matches!(test_err, CairnError::PolicyDenied(_)),
            "expected PolicyDenied in test_ai_connection for `{provider}`, got {test_err:?}"
        );

        let assist_err = ai_assist_impl(
            &state,
            AiAssistRequest {
                session_id: None,
                task_kind: AiTaskKind::Chat,
                prompt: "Show all tables".to_string(),
                history: vec![AiChatMessage::user("hi")],
                current_sql: None,
                error_message: None,
                explain_plan_summary: None,
                locale: Some("en".to_string()),
                include_schema_context: Some(true),
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(assist_err, CairnError::PolicyDenied(_)),
            "expected PolicyDenied in ai_assist for `{provider}`, got {assist_err:?}"
        );
    }

    // Enterprise forceAirGapped overrides user air_gapped=false as well!
    let ent_path = dir.path().join("ent-airgap.json");
    std::fs::write(&ent_path, r#"{"forceAirGapped": true}"#).unwrap();
    let ent_state = AppState::in_memory_for_test(dir.path().join("spill-ent"))
        .unwrap()
        .with_enterprise_policy_path(ent_path);
    save_ai_config_impl(
        &ent_state,
        SaveAiConfigRequest {
            provider: "anthropic".to_string(),
            model: None,
            base_url: None,
            aws_region: None,
            aws_access_key_id: None,
            max_tokens: None,
            include_schema_context: None,
            api_key: Some("sk-ent-test".to_string()),
            aws_secret_access_key: None,
            aws_session_token: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        test_ai_connection_impl(&ent_state, None).await.unwrap_err(),
        CairnError::PolicyDenied(_)
    ));
    assert!(matches!(
        ai_assist_impl(
            &ent_state,
            AiAssistRequest {
                session_id: None,
                task_kind: AiTaskKind::GenerateQuery,
                prompt: "List recent orders".to_string(),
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
        CairnError::PolicyDenied(_)
    ));
}
