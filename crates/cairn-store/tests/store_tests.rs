use cairn_core::{ConnectionConfig, EngineId, EnvironmentTag};
use cairn_store::{AppSettings, Store};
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
