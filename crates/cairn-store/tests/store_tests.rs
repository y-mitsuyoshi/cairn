use cairn_core::{
    now_epoch_ms, AuditOutcome, AuditSink, ColumnMeta, ConnectionConfig, CredentialKind, EngineId,
    EnvironmentTag, ExecutionContext, RedactedAuditEvent, RelationalSchema, SchemaNamespace,
    TableMeta,
};
use cairn_store::{
    AppSettings, HostKeyCheckResult, KeyringCredentialProvider, Store, StoreAuditSink,
};
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn store_persists_profiles_redacts_history_and_manages_air_gapped_settings() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("store.sqlite");
    let store = Store::open(&db_path).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "cairn-store SQLite file must be 0600");
    }

    // 1. Profile CRUD (non-secret metadata only)
    let profile = ConnectionConfig {
        profile_id: Uuid::new_v4(),
        name: "Local Analytics SQLite".to_string(),
        engine: EngineId::Sqlite,
        environment: EnvironmentTag::Development,
        read_only: true,
        host: None,
        port: None,
        database: None,
        username: None,
        file_path: Some("/tmp/analytics.db".to_string()),
        tls_enabled: false,
        ssh_enabled: false,
    };

    store.profiles().upsert(&profile).unwrap();
    let fetched = store.profiles().get(profile.profile_id).unwrap().unwrap();
    assert_eq!(fetched, profile);
    assert_eq!(store.profiles().list().unwrap().len(), 1);

    // 2. Query history automatically redacts credentials
    let entry = store
        .history()
        .record(
            profile.profile_id,
            EngineId::Postgres,
            EnvironmentTag::Production,
            "SELECT * FROM secrets WHERE password='MySecretValue99' -- postgres://admin:pw123@db/app",
            "succeeded",
            12,
            Some(4),
        )
        .unwrap();
    assert!(!entry.redacted_sql.contains("MySecretValue99"));
    assert!(!entry.redacted_sql.contains("pw123"));
    assert!(entry.redacted_sql.contains("[REDACTED]"));

    let recent = store.history().list_recent(10).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].redacted_sql, entry.redacted_sql);

    // 3. Settings default + Air-Gapped toggle persistence
    let defaults = store.settings().get().unwrap();
    assert!(!defaults.air_gapped);

    let updated = AppSettings {
        air_gapped: true,
        default_page_size: 500,
        theme: "dark".to_string(),
    };
    store.settings().set(&updated).unwrap();
    assert_eq!(store.settings().get().unwrap(), updated);

    assert!(store.profiles().delete(profile.profile_id).unwrap());
    assert!(store.profiles().get(profile.profile_id).unwrap().is_none());
}

#[test]
fn schema_cache_respects_ttl_and_invalidation() {
    let store = Store::open_in_memory().unwrap();
    let profile_id = Uuid::new_v4();
    let schema = RelationalSchema {
        namespaces: vec![SchemaNamespace {
            name: "public".to_string(),
            tables: vec![TableMeta {
                name: "orders".to_string(),
                kind: "table".to_string(),
                columns: vec![ColumnMeta {
                    name: "id".to_string(),
                    data_type: "bigint".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                }],
                indexes: vec![],
            }],
        }],
    };

    store.schema_cache().put(profile_id, &schema, 60).unwrap();

    let now = now_epoch_ms();
    let hit = store
        .schema_cache()
        .get_fresh_at(profile_id, now + 10_000)
        .unwrap();
    assert_eq!(hit, Some(schema));

    let expired = store
        .schema_cache()
        .get_fresh_at(profile_id, now + 120_000)
        .unwrap();
    assert!(expired.is_none());

    store.schema_cache().invalidate(profile_id).unwrap();
    assert!(store
        .schema_cache()
        .get_fresh_at(profile_id, now)
        .unwrap()
        .is_none());
}

#[test]
fn ssh_known_hosts_pins_and_detects_mitm_mismatch() {
    let store = Store::open_in_memory().unwrap();
    let kh = store.known_hosts();

    // Rejects unknown host when TOFU is disabled
    let err = kh.verify_or_pin("bastion.example.com:22", "ssh-ed25519", "SHA256:abc", false);
    assert!(err.is_err());

    // Pins on first use when TOFU is enabled
    let first = kh
        .verify_or_pin("bastion.example.com:22", "ssh-ed25519", "SHA256:abc", true)
        .unwrap();
    assert_eq!(first, HostKeyCheckResult::NewlyTrusted);

    // Subsequent identical key is trusted even with TOFU disabled
    let second = kh
        .verify_or_pin("bastion.example.com:22", "ssh-ed25519", "SHA256:abc", false)
        .unwrap();
    assert_eq!(second, HostKeyCheckResult::Trusted);

    // Different key triggers explicit Mismatch (MITM defense)
    let mismatch = kh
        .verify_or_pin("bastion.example.com:22", "ssh-ed25519", "SHA256:EVIL", true)
        .unwrap();
    assert_eq!(
        mismatch,
        HostKeyCheckResult::Mismatch {
            expected: "SHA256:abc".to_string(),
            actual: "SHA256:EVIL".to_string(),
        }
    );

    assert_eq!(kh.list().unwrap().len(), 1);
    assert!(kh.remove("bastion.example.com:22").unwrap());
    assert!(kh.get("bastion.example.com:22").unwrap().is_none());
}

#[tokio::test]
async fn store_audit_sink_and_keyring_account_key_separation() {
    let store = Store::open_in_memory().unwrap();
    let sink = StoreAuditSink::new(store.clone());
    let pid = Uuid::new_v4();

    let key = KeyringCredentialProvider::account_key(pid, CredentialKind::DatabasePassword);
    assert_eq!(key, format!("{pid}:db_password"));

    let ctx = ExecutionContext::new(pid, EnvironmentTag::Production, true);
    let evt = RedactedAuditEvent::new(
        &ctx,
        EngineId::TiDb,
        "SELECT 1; -- token=super_secret_token",
        AuditOutcome::Succeeded,
        5,
        Some(1),
        None,
    );
    sink.record(evt).await.unwrap();

    let recent = store.history().list_recent(5).unwrap();
    assert_eq!(recent.len(), 1);
    assert!(!recent[0].redacted_sql.contains("super_secret_token"));
    assert!(recent[0].redacted_sql.contains("[REDACTED]"));
}
