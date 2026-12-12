use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_core::{
    CairnError, ConnectionConfig, CredentialKind, EngineId, EnvironmentTag, Redactor, SecretString,
};
use cairn_desktop_lib::commands::{
    check_for_updates_preflight_impl, connect_spanner_sidecar_impl, connect_sqlite_impl,
    execute_sql_impl, resolve_spanner_sidecar_binary_strict, set_connection_read_only_impl,
    update_app_settings_impl, ConnectMongodbRequest, ConnectMysqlRequest, ConnectPostgresRequest,
    ConnectRedisRequest, ConnectSpannerSidecarRequest, ConnectSqliteRequest, ExecuteSqlRequest,
    SaveProfileRequest, SshConnectInput,
};
use cairn_desktop_lib::ensure_rustls_crypto_provider;
use cairn_desktop_lib::state::AppState;
use cairn_desktop_lib::updater::{
    load_enterprise_policy, load_enterprise_policy_fail_closed, EffectiveSecurityPolicy,
    EnterprisePolicy,
};
use cairn_drivers_nosql::RedisTopologyConfig;
use cairn_store::{AppSettings, Store};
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
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(spanner_err, CairnError::PolicyDenied(_)));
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
        host: "pg.internal".to_string(),
        port: Some(5432),
        database: "app".to_string(),
        username: "svc".to_string(),
        password: Some("PG_SUPER_SECRET".to_string()),
        environment: Some(EnvironmentTag::Production),
        read_only: Some(true),
        tls: None,
        ssh: Some(ssh),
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
    };
    assert!(!format!("{mongo_req:?}").contains("MONGO_URI_SECRET"));

    let redis_req = ConnectRedisRequest {
        profile_id: None,
        engine: Some(EngineId::Valkey),
        topology: RedisTopologyConfig::Standalone {
            url: "rediss://acl:REDIS_URI_SECRET@cache.internal:6379/0".to_string(),
        },
        environment: None,
        read_only: Some(true),
    };
    assert!(!format!("{redis_req:?}").contains("REDIS_URI_SECRET"));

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
        },
        password: Some("PROFILE_PW_SECRET".to_string()),
        secrets: Some(secrets),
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
