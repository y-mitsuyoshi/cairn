use std::collections::HashMap;

use cairn_core::{
    now_epoch_ms, AuditOutcome, AuditSink, ColumnMeta, ConnectionConfig, CredentialKind, EngineId,
    EnvironmentTag, ExecutionContext, ForeignKeyMeta, Paradigm, RedactedAuditEvent,
    RelationalSchema, SchemaNamespace, SecretString, TableMeta,
};
use cairn_store::{
    chunk_account_key, delete_secret_chunked, normalize_ai_aws_region, normalize_ai_provider,
    normalize_locale, normalize_update_channel, resolve_secret_chunked, split_secret_utf8_chunks,
    store_secret_chunked, validate_ai_base_url, validate_profile_has_no_secrets,
    validate_update_feed_url, AiSettings, AppSettings, HostKeyCheckResult,
    KeyringCredentialProvider, KeyringSlotStore, SavedQuery, Store, StoreAuditSink,
    MAX_HISTORY_SQL_BYTES, MAX_KEYRING_SECRET_BYTES, MAX_PROFILES_IMPORT_BYTES,
    MAX_PROFILE_EXTRA_OPTIONS_BYTES, MAX_SAVED_QUERY_TEXT_BYTES, SUPPORTED_AI_PROVIDERS,
    WINDOWS_KEYRING_CHUNK_BYTES,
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
        let dir_mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "cairn-store parent dir must be 0700");
        let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "cairn-store SQLite file must be 0600");
        for suffix in ["-wal", "-shm"] {
            let mut os = db_path.as_os_str().to_os_string();
            os.push(suffix);
            let sidecar = std::path::PathBuf::from(os);
            if sidecar.exists() {
                let smode = std::fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777;
                assert_eq!(smode, 0o600, "SQLite sidecar {suffix} must be 0600");
            }
        }
    }

    // 1. Profile CRUD (non-secret metadata + extra_options_json)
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
        extra_options_json: Some(r#"{"sshHost":"bastion.internal","sshPort":22}"#.to_string()),
    };

    store.profiles().upsert(&profile).unwrap();
    let fetched = store.profiles().get(profile.profile_id).unwrap().unwrap();
    assert_eq!(fetched, profile);
    assert_eq!(store.profiles().list().unwrap().len(), 1);

    // Re-opening existing DB verifies migration v3 idempotency and data retention.
    let reopened = Store::open(&db_path).unwrap();
    let fetched_again = reopened
        .profiles()
        .get(profile.profile_id)
        .unwrap()
        .unwrap();
    assert_eq!(fetched_again, profile);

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

    // 3. Settings default + Air-Gapped toggle + locale persistence
    let defaults = store.settings().get().unwrap();
    assert!(!defaults.air_gapped);
    assert_eq!(defaults.locale, "en");

    let updated = AppSettings {
        air_gapped: true,
        default_page_size: 500,
        theme: "dark".to_string(),
        locale: "ja".to_string(),
        ..AppSettings::default()
    };
    store.settings().set(&updated).unwrap();
    assert_eq!(store.settings().get().unwrap(), updated);

    assert!(store.profiles().delete(profile.profile_id).unwrap());
    assert!(store.profiles().get(profile.profile_id).unwrap().is_none());
}

#[test]
fn history_repo_supports_filtering_like_escaping_profile_clear_and_pruning() {
    let store = Store::open_in_memory().unwrap();
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();

    store
        .history()
        .record(
            p1,
            EngineId::Postgres,
            EnvironmentTag::Development,
            "SELECT * FROM orders",
            "succeeded",
            5,
            Some(10),
        )
        .unwrap();
    store
        .history()
        .record(
            p1,
            EngineId::Postgres,
            EnvironmentTag::Development,
            "SELECT * FROM users WHERE name LIKE '100%_test'",
            "succeeded",
            7,
            Some(2),
        )
        .unwrap();
    store
        .history()
        .record(
            p2,
            EngineId::Mysql,
            EnvironmentTag::Production,
            "SELECT * FROM orders WHERE id = 1",
            "succeeded",
            9,
            Some(1),
        )
        .unwrap();

    // Profile filter
    let p1_rows = store.history().list_filtered(Some(p1), None, 20).unwrap();
    assert_eq!(p1_rows.len(), 2);

    // Search filter (case-insensitive)
    let order_rows = store
        .history()
        .list_filtered(None, Some("ORDERS"), 20)
        .unwrap();
    assert_eq!(order_rows.len(), 2);

    // Combined profile + search filter
    let p2_orders = store
        .history()
        .list_filtered(Some(p2), Some("orders"), 20)
        .unwrap();
    assert_eq!(p2_orders.len(), 1);
    assert_eq!(p2_orders[0].profile_id, p2);

    // LIKE wildcard characters `%` and `_` in search are escaped literally.
    let literal_pct = store
        .history()
        .list_filtered(None, Some("100%_test"), 20)
        .unwrap();
    assert_eq!(literal_pct.len(), 1);
    let no_false_match = store
        .history()
        .list_filtered(None, Some("100X_test"), 20)
        .unwrap();
    assert!(no_false_match.is_empty());

    // Prune keeps only most-recent N rows.
    let pruned = store.history().prune(2).unwrap();
    assert_eq!(pruned, 1);
    assert_eq!(store.history().list_recent(10).unwrap().len(), 2);

    // Clear for a single profile preserves the other profile's history.
    let deleted = store.history().clear_for_profile(p2).unwrap();
    assert_eq!(deleted, 1);
    assert_eq!(
        store
            .history()
            .list_filtered(Some(p2), None, 10)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store
            .history()
            .list_filtered(Some(p1), None, 10)
            .unwrap()
            .len(),
        1
    );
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
                foreign_keys: vec![ForeignKeyMeta {
                    name: "fk_orders_user".to_string(),
                    columns: vec!["user_id".to_string()],
                    referenced_table: "users".to_string(),
                    referenced_columns: vec!["id".to_string()],
                }],
                parent_table: None,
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
fn ssh_known_hosts_pins_updates_and_detects_mitm_mismatch() {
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

    // Explicit user-confirmed upsert rotates fingerprint cleanly.
    let updated = kh
        .upsert("bastion.example.com:22", "ssh-ed25519", "SHA256:rotated")
        .unwrap();
    assert_eq!(updated.sha256_fingerprint, "SHA256:rotated");
    assert_eq!(
        kh.verify_or_pin(
            "bastion.example.com:22",
            "ssh-ed25519",
            "SHA256:rotated",
            false
        )
        .unwrap(),
        HostKeyCheckResult::Trusted
    );

    assert_eq!(kh.list().unwrap().len(), 1);
    assert!(kh.remove("bastion.example.com:22").unwrap());
    assert!(kh.get("bastion.example.com:22").unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn store_open_rejects_symlinked_database_file() {
    let dir = tempdir().unwrap();
    let real_file = dir.path().join("real.sqlite");
    let link_file = dir.path().join("link.sqlite");
    std::fs::write(&real_file, b"").unwrap();
    std::os::unix::fs::symlink(&real_file, &link_file).unwrap();

    let err = Store::open(&link_file).err().unwrap();
    assert_eq!(err.code(), "STORAGE");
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
        "ALTER USER bob IDENTIFIED BY 'super_secret_token'",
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

#[test]
fn migration_v4_saved_queries_repo_crud_filtering_and_reopen_idempotency() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("saved_queries.sqlite");
    let store = Store::open(&db_path).unwrap();
    let repo = store.saved_queries();

    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();

    let q1 = SavedQuery {
        id: Uuid::new_v4(),
        title: "  Active Orders  ".to_string(),
        description: Some("Lists recent orders".to_string()),
        folder: Some("  Analytics  ".to_string()),
        engine: Some(EngineId::Postgres),
        profile_id: Some(p1),
        paradigm: Paradigm::Relational,
        query_text: "SELECT * FROM orders WHERE status = :status".to_string(),
        tags: vec![
            "sql".to_string(),
            " SQL ".to_string(),
            "orders".to_string(),
            "".to_string(),
        ],
        params_schema_json: Some(r#"[{"name":"status","kind":"string"}]"#.to_string()),
        pinned: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let saved1 = repo.upsert(&q1).unwrap();
    assert_eq!(saved1.title, "Active Orders");
    assert_eq!(saved1.folder.as_deref(), Some("Analytics"));
    assert_eq!(saved1.tags, vec!["sql", "orders"]);
    assert!(saved1.created_at_ms > 0);
    assert!(saved1.updated_at_ms >= saved1.created_at_ms);

    let q2 = SavedQuery {
        id: Uuid::new_v4(),
        title: "Pinned Mongo Diagnostics".to_string(),
        description: Some("Checks 100%_healthy status".to_string()),
        folder: Some("Ops".to_string()),
        engine: Some(EngineId::MongoDb),
        profile_id: Some(p2),
        paradigm: Paradigm::Document,
        query_text: r#"{"status":"open"}"#.to_string(),
        tags: vec!["postgresql".to_string(), "ops".to_string()],
        params_schema_json: None,
        pinned: true,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let saved2 = repo.upsert(&q2).unwrap();

    // Pinned query floats to top
    let all = repo.list_filtered(None, None, None, None, 20).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].id, saved2.id);
    assert_eq!(all[1].id, saved1.id);

    // Exact case-insensitive tag match must NOT match substring `"sql"` inside `"postgresql"`
    let sql_tagged = repo
        .list_filtered(None, Some("SQL"), None, None, 20)
        .unwrap();
    assert_eq!(sql_tagged.len(), 1);
    assert_eq!(sql_tagged[0].id, saved1.id);

    // Folder filter + profile filter + escaped LIKE search
    let ops = repo
        .list_filtered(Some("Ops"), None, None, None, 20)
        .unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].id, saved2.id);

    let p1_only = repo.list_filtered(None, None, Some(p1), None, 20).unwrap();
    assert_eq!(p1_only.len(), 1);
    assert_eq!(p1_only[0].id, saved1.id);

    let like_lit = repo
        .list_filtered(None, None, None, Some("100%_healthy"), 20)
        .unwrap();
    assert_eq!(like_lit.len(), 1);
    assert_eq!(like_lit[0].id, saved2.id);
    assert!(repo
        .list_filtered(None, None, None, Some("100X_healthy"), 20)
        .unwrap()
        .is_empty());

    assert_eq!(repo.list_folders().unwrap(), vec!["Analytics", "Ops"]);

    // Update preserves original `created_at_ms`
    let mut updated_q1 = saved1.clone();
    updated_q1.title = "Active Orders v2".to_string();
    let resaved1 = repo.upsert(&updated_q1).unwrap();
    assert_eq!(resaved1.created_at_ms, saved1.created_at_ms);
    assert_eq!(resaved1.title, "Active Orders v2");

    // Validation rejects empty title or empty query_text
    let mut bad = saved1.clone();
    bad.title = "   ".to_string();
    assert_eq!(repo.upsert(&bad).unwrap_err().code(), "INVALID_INPUT");

    // Re-open DB to verify atomic Migration v4 idempotency and durability
    drop(store);
    let reopened = Store::open(&db_path).unwrap();
    let fetched = reopened.saved_queries().get(saved1.id).unwrap().unwrap();
    assert_eq!(fetched.title, "Active Orders v2");
    assert!(reopened.saved_queries().delete(saved1.id).unwrap());
    assert!(!reopened.saved_queries().delete(saved1.id).unwrap());
    assert!(reopened.saved_queries().get(saved1.id).unwrap().is_none());
}

#[test]
fn store_open_succeeds_in_shared_temp_dir_without_failing_parent_acl() {
    let unique = format!("cairn-shared-tmp-test-{}.sqlite", Uuid::new_v4());
    let db_path = std::env::temp_dir().join(unique);
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            for suffix in ["-wal", "-shm"] {
                let mut os = self.0.as_os_str().to_os_string();
                os.push(suffix);
                let _ = std::fs::remove_file(std::path::PathBuf::from(os));
            }
        }
    }
    let _cleanup = Cleanup(db_path.clone());

    let store = Store::open(&db_path).unwrap();
    assert!(store.saved_queries().list_folders().unwrap().is_empty());
}

#[derive(Default)]
struct InMemorySlotStore {
    slots: HashMap<String, String>,
}

impl KeyringSlotStore for InMemorySlotStore {
    fn get_slot(&self, account: &str) -> cairn_core::CairnResult<Option<String>> {
        Ok(self.slots.get(account).cloned())
    }

    fn set_slot(&mut self, account: &str, value: &str) -> cairn_core::CairnResult<()> {
        self.slots.insert(account.to_string(), value.to_string());
        Ok(())
    }

    fn delete_slot(&mut self, account: &str) -> cairn_core::CairnResult<bool> {
        Ok(self.slots.remove(account).is_some())
    }
}

#[test]
fn keyring_chunking_splits_large_secrets_utf8_safely_and_cleans_all_chunks() {
    // 1. Multi-byte UTF-8 boundary splitting (Japanese + 4-byte emoji) never panics
    let utf8_secret = "秘密🔑".repeat(400);
    let chunks = split_secret_utf8_chunks(&utf8_secret, 100);
    assert!(chunks.len() > 10);
    for c in &chunks {
        assert!(c.len() <= 100);
    }
    assert_eq!(chunks.concat(), utf8_secret);

    // 2. Full store/resolve/shrink/delete lifecycle with Windows chunk limit
    let mut backend = InMemorySlotStore::default();
    let account =
        KeyringCredentialProvider::account_key(Uuid::new_v4(), CredentialKind::SshPrivateKey);

    // Short secret stores directly in primary slot
    store_secret_chunked(
        &mut backend,
        &account,
        &SecretString::new("short-pw"),
        Some(WINDOWS_KEYRING_CHUNK_BYTES),
    )
    .unwrap();
    assert_eq!(backend.slots.len(), 1);
    assert_eq!(
        resolve_secret_chunked(&backend, &account)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("short-pw")
    );

    // Large 4096-byte SSH key / GCP SA JSON splits cleanly across `<account>:chunk:0..N`
    let large_pem = format!(
        "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
        "AbCdEf0123456789".repeat(256)
    );
    assert!(large_pem.len() > 4_000);
    store_secret_chunked(
        &mut backend,
        &account,
        &SecretString::new(large_pem.clone()),
        Some(WINDOWS_KEYRING_CHUNK_BYTES),
    )
    .unwrap();
    assert!(backend.slots.len() >= 6); // 1 manifest + 5 chunks
    for (k, v) in &backend.slots {
        assert!(
            v.len() <= WINDOWS_KEYRING_CHUNK_BYTES,
            "slot `{k}` exceeded safe Windows chunk size: {}",
            v.len()
        );
    }
    assert_eq!(
        resolve_secret_chunked(&backend, &account)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some(large_pem.as_str())
    );

    // Overwriting with a smaller chunked secret removes stale trailing chunks
    let medium = "M".repeat(2_200);
    store_secret_chunked(
        &mut backend,
        &account,
        &SecretString::new(medium.clone()),
        Some(WINDOWS_KEYRING_CHUNK_BYTES),
    )
    .unwrap();
    assert_eq!(backend.slots.len(), 4); // 1 manifest + 3 chunks
    assert!(!backend.slots.contains_key(&chunk_account_key(&account, 3)));
    assert!(!backend.slots.contains_key(&chunk_account_key(&account, 4)));
    assert_eq!(
        resolve_secret_chunked(&backend, &account)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some(medium.as_str())
    );

    // Missing chunk surfaces clear storage error
    backend.slots.remove(&chunk_account_key(&account, 1));
    assert_eq!(
        resolve_secret_chunked(&backend, &account)
            .unwrap_err()
            .code(),
        "STORAGE"
    );

    // Delete removes primary and ALL remaining/orphaned chunks
    backend
        .slots
        .insert(chunk_account_key(&account, 1), "x".to_string());
    backend
        .slots
        .insert(chunk_account_key(&account, 3), "orphan".to_string());
    delete_secret_chunked(&mut backend, &account).unwrap();
    assert!(backend.slots.is_empty());

    // Literal value colliding with manifest prefix still roundtrips losslessly
    let tricky = "__cairn_chunked_v1__:99";
    store_secret_chunked(
        &mut backend,
        &account,
        &SecretString::new(tricky),
        Some(WINDOWS_KEYRING_CHUNK_BYTES),
    )
    .unwrap();
    assert_eq!(
        resolve_secret_chunked(&backend, &account)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some(tricky)
    );
    delete_secret_chunked(&mut backend, &account).unwrap();
    assert!(backend.slots.is_empty());
}

#[test]
fn round4_settings_locale_validation_and_backwards_compat_default() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.settings().get().unwrap().locale, "en");

    // Legacy JSON without `locale` field deserializes cleanly to "en"
    let legacy: AppSettings =
        serde_json::from_str(r#"{"air_gapped":false,"default_page_size":200,"theme":"dark"}"#)
            .unwrap();
    assert_eq!(legacy.locale, "en");

    // Supported locales normalize and persist cleanly
    for (input, expected) in [
        ("en", "en"),
        ("ja", "ja"),
        ("zh-cn", "zh-CN"),
        ("zh-CN", "zh-CN"),
        ("ES", "es"),
    ] {
        assert_eq!(normalize_locale(input).unwrap(), expected);
        let s = AppSettings {
            locale: input.to_string(),
            ..Default::default()
        };
        store.settings().set(&s).unwrap();
        assert_eq!(store.settings().get().unwrap().locale, expected);
    }

    // Unsupported locale rejected cleanly
    let bad = AppSettings {
        locale: "xx-INVALID".to_string(),
        ..Default::default()
    };
    assert_eq!(
        store.settings().set(&bad).unwrap_err().code(),
        "INVALID_INPUT"
    );
}

#[test]
fn round4_h5_profile_repo_rejects_secrets_and_supports_safe_export_import() {
    let store = Store::open_in_memory().unwrap();
    let repo = store.profiles();

    let clean_profile = ConnectionConfig {
        profile_id: Uuid::new_v4(),
        name: "Analytics ClickHouse".to_string(),
        engine: EngineId::ClickHouse,
        environment: EnvironmentTag::Staging,
        read_only: true,
        host: Some("ch.internal".to_string()),
        port: Some(8443),
        database: Some("analytics".to_string()),
        username: Some("readonly".to_string()),
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: Some(
            r##"{"color":"#2563eb","folder":"Analytics","favorite":true}"##.to_string(),
        ),
    };
    validate_profile_has_no_secrets(&clean_profile).unwrap();
    repo.upsert(&clean_profile).unwrap();

    // Reject URI password (including `/`, `?`, `#` in password)
    let mut uri_secret = clean_profile.clone();
    uri_secret.host = Some("postgres://admin:p/a?s#w@db.internal:5432/app".to_string());
    assert_eq!(
        repo.upsert(&uri_secret).unwrap_err().code(),
        "INVALID_INPUT"
    );

    // Reject PEM private key in extra_options_json
    let mut pem_secret = clean_profile.clone();
    pem_secret.extra_options_json = Some(
        r#"{"notes":"-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----"}"#.to_string(),
    );
    assert_eq!(
        repo.upsert(&pem_secret).unwrap_err().code(),
        "INVALID_INPUT"
    );

    // Reject forbidden secret keys in extra_options_json
    for secret_json in [
        r#"{"password":"leak"}"#,
        r#"{"xClickhouseKey":"leak"}"#,
        r#"{"awsSecretAccessKey":"leak"}"#,
        r#"{"__proto__":{"admin":true}}"#,
    ] {
        let mut bad = clean_profile.clone();
        bad.extra_options_json = Some(secret_json.to_string());
        assert_eq!(
            repo.upsert(&bad).unwrap_err().code(),
            "INVALID_INPUT",
            "expected rejection for {secret_json}"
        );
    }

    // Export non-secret JSON and re-import into same store (must regenerate conflicting UUID!)
    let exported = repo.export_profiles_json().unwrap();
    assert!(exported.contains("Analytics ClickHouse"));
    assert!(exported.contains("\"app\": \"cairn\""));

    let reimport = repo.import_profiles_json(&exported).unwrap();
    assert_eq!(reimport.imported_count, 1);
    assert_eq!(reimport.skipped_count, 0);
    assert!(
        reimport
            .warnings
            .iter()
            .any(|w| w.contains("conflicted with an existing")),
        "expected UUID conflict warning: {:?}",
        reimport.warnings
    );
    assert_eq!(repo.list().unwrap().len(), 2);

    // Importing a profile with insecure TLS/SSH bypass flags strips them and warns
    let insecure_bundle = serde_json::json!({
        "version": 1,
        "app": "cairn",
        "profiles": [{
            "profile_id": Uuid::new_v4(),
            "name": "Imported Dev PG",
            "engine": "postgres",
            "environment": "development",
            "read_only": false,
            "host": "db.dev.local",
            "port": 5432,
            "database": "app",
            "username": "dev",
            "file_path": null,
            "tls_enabled": true,
            "ssh_enabled": true,
            "extra_options_json": "{\"color\":\"#10b981\",\"folder\":\"Team\",\"favorite\":false,\"tlsAcceptInvalidCerts\":true,\"sshTrustOnFirstUse\":true,\"sshHost\":\"bastion.dev\"}"
        }]
    })
    .to_string();

    let res = repo.import_profiles_json(&insecure_bundle).unwrap();
    assert_eq!(res.imported_count, 1);
    assert!(
        res.warnings
            .iter()
            .any(|w| w.contains("tlsAcceptInvalidCerts")),
        "{:?}",
        res.warnings
    );
    assert!(
        res.warnings
            .iter()
            .any(|w| w.contains("sshTrustOnFirstUse")),
        "{:?}",
        res.warnings
    );

    let imported = repo
        .list()
        .unwrap()
        .into_iter()
        .find(|p| p.name == "Imported Dev PG")
        .unwrap();
    let extra = imported.extra_options_json.unwrap();
    assert!(!extra.contains("tlsAcceptInvalidCerts"), "{extra}");
    assert!(!extra.contains("sshTrustOnFirstUse"), "{extra}");
    assert!(extra.contains("\"color\":\"#10b981\""), "{extra}");
    assert!(extra.contains("\"folder\":\"Team\""), "{extra}");
    assert!(extra.contains("\"sshHost\":\"bastion.dev\""), "{extra}");

    // Import rejects prototype pollution, raw secret fields, and >2 MiB payloads
    let proto_payload = r#"{"version":1,"app":"cairn","profiles":[],"__proto__":{"evil":true}}"#;
    assert_eq!(
        repo.import_profiles_json(proto_payload).unwrap_err().code(),
        "INVALID_INPUT"
    );

    let secret_payload = serde_json::json!({
        "version": 1,
        "app": "cairn",
        "profiles": [{
            "profile_id": "00000000-0000-0000-0000-000000000001",
            "name": "Bad",
            "engine": "postgres",
            "environment": "development",
            "read_only": true,
            "host": "db",
            "port": 5432,
            "database": "app",
            "username": "u",
            "file_path": null,
            "tls_enabled": true,
            "ssh_enabled": false,
            "password": "leak"
        }]
    })
    .to_string();
    assert_eq!(
        repo.import_profiles_json(&secret_payload)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );

    let oversized = " ".repeat(MAX_PROFILES_IMPORT_BYTES + 1);
    assert_eq!(
        repo.import_profiles_json(&oversized).unwrap_err().code(),
        "INVALID_INPUT"
    );
}

#[cfg(unix)]
#[test]
fn round5_store_open_rejects_symlinked_wal_sidecar() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("meta.sqlite");
    let target = dir.path().join("victim.txt");
    let wal_link = dir.path().join("meta.sqlite-wal");
    std::fs::write(&target, b"important").unwrap();
    std::os::unix::fs::symlink(&target, &wal_link).unwrap();

    let err = Store::open(&db_path).err().unwrap();
    assert_eq!(err.code(), "STORAGE");
    assert_eq!(std::fs::read(&target).unwrap(), b"important");
}

#[test]
fn round5_store_strips_rogue_ca_on_import_enforces_limits_and_keyring_cap() {
    let store = Store::open_in_memory().unwrap();
    let repo = store.profiles();

    // Rogue caCertPem / tlsCaCertPem stripped on import with warning
    let ca_bundle = serde_json::json!({
        "version": 1,
        "app": "cairn",
        "profiles": [{
            "profile_id": Uuid::new_v4(),
            "name": "Shared PG",
            "engine": "postgres",
            "environment": "development",
            "read_only": true,
            "host": "db.shared.local",
            "port": 5432,
            "database": "app",
            "username": "reader",
            "file_path": null,
            "tls_enabled": true,
            "ssh_enabled": false,
            "extra_options_json": "{\"color\":\"#2563eb\",\"caCertPem\":\"-----BEGIN CERTIFICATE-----\\nROGUE\\n-----END CERTIFICATE-----\",\"tlsCaCertPem\":\"rogue2\"}"
        }]
    })
    .to_string();
    let import_res = repo.import_profiles_json(&ca_bundle).unwrap();
    assert_eq!(import_res.imported_count, 1);
    assert!(
        import_res.warnings.iter().any(|w| w.contains("caCertPem")),
        "{:?}",
        import_res.warnings
    );
    let saved = repo.list().unwrap();
    let extra = saved[0].extra_options_json.as_deref().unwrap_or("");
    assert!(!extra.contains("caCertPem"), "{extra}");
    assert!(!extra.contains("tlsCaCertPem"), "{extra}");
    assert!(extra.contains("#2563eb"), "{extra}");

    // Oversized extra_options_json and secretAccessKey rejected on upsert
    let mut bad_profile = saved[0].clone();
    bad_profile.extra_options_json = Some(format!(
        r#"{{"notes":"{}"}}"#,
        "x".repeat(MAX_PROFILE_EXTRA_OPTIONS_BYTES + 16)
    ));
    assert_eq!(
        repo.upsert(&bad_profile).unwrap_err().code(),
        "INVALID_INPUT"
    );

    bad_profile.extra_options_json = Some(r#"{"secretAccessKey":"aws_secret_leak"}"#.to_string());
    assert_eq!(
        repo.upsert(&bad_profile).unwrap_err().code(),
        "INVALID_INPUT"
    );

    // SavedQueryRepo enforces size cap, secret check, and SQL LIMIT on tag filtering
    let sq_repo = store.saved_queries();
    let base_q = SavedQuery {
        id: Uuid::new_v4(),
        title: "Q".to_string(),
        description: None,
        folder: None,
        engine: Some(EngineId::Postgres),
        profile_id: None,
        paradigm: Paradigm::Relational,
        query_text: "SELECT 1".to_string(),
        tags: vec!["ops".to_string()],
        params_schema_json: None,
        pinned: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let mut big_q = base_q.clone();
    big_q.query_text = "A".repeat(MAX_SAVED_QUERY_TEXT_BYTES + 1);
    assert_eq!(sq_repo.upsert(&big_q).unwrap_err().code(), "INVALID_INPUT");

    let mut uri_q = base_q.clone();
    uri_q.query_text = "SELECT 'postgres://admin:pw@host/db'".to_string();
    assert_eq!(sq_repo.upsert(&uri_q).unwrap_err().code(), "INVALID_INPUT");

    for idx in 0..5 {
        let mut q = base_q.clone();
        q.id = Uuid::new_v4();
        q.title = format!("Ops {idx}");
        sq_repo.upsert(&q).unwrap();
    }
    let limited = sq_repo
        .list_filtered(None, Some("OPS"), None, None, 2)
        .unwrap();
    assert_eq!(limited.len(), 2);

    // HistoryRepo caps oversized SQL safely
    let huge_sql = format!("SELECT '{}'", "x".repeat(MAX_HISTORY_SQL_BYTES + 500));
    let hist = store
        .history()
        .record(
            Uuid::new_v4(),
            EngineId::Postgres,
            EnvironmentTag::Development,
            &huge_sql,
            "succeeded",
            1,
            None,
        )
        .unwrap();
    assert!(hist.redacted_sql.ends_with("...[truncated]"));
    assert!(hist.redacted_sql.len() <= MAX_HISTORY_SQL_BYTES + 32);

    // Keyring store_secret_chunked enforces 64 KiB cap even when max_chunk_bytes == None (Unix/macOS)
    let mut slots = InMemorySlotStore::default();
    let huge_secret = SecretString::new("s".repeat(MAX_KEYRING_SECRET_BYTES + 1));
    assert_eq!(
        store_secret_chunked(&mut slots, "acct", &huge_secret, None)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
}

#[test]
fn round5_app_settings_updater_fields_backwards_compat_and_validation() {
    // 1. Backwards-compatible deserialization of legacy app_settings_v1 JSON without updater fields
    let legacy: AppSettings = serde_json::from_str(
        r#"{"air_gapped":false,"default_page_size":200,"theme":"dark","locale":"ja"}"#,
    )
    .unwrap();
    assert_eq!(legacy.locale, "ja");
    assert!(legacy.auto_check_updates);
    assert_eq!(legacy.update_channel, "stable");
    assert_eq!(legacy.update_feed_url, None);
    assert_eq!(legacy.skipped_update_version, None);

    // 2. Channel normalization & validation
    assert_eq!(normalize_update_channel("stable").unwrap(), "stable");
    assert_eq!(normalize_update_channel(" BETA ").unwrap(), "beta");
    assert_eq!(
        normalize_update_channel("nightly").unwrap_err().code(),
        "INVALID_INPUT"
    );

    // 3. Feed URL validation (strict https://, strips trailing slash, blocks http/userinfo/query/frag/ws)
    assert_eq!(
        validate_update_feed_url("https://cairn.example.workers.dev/").unwrap(),
        "https://cairn.example.workers.dev"
    );
    assert_eq!(
        validate_update_feed_url("https://releases.cairn.dev:8443/v1///").unwrap(),
        "https://releases.cairn.dev:8443/v1"
    );
    for bad_url in [
        "http://cairn.example.workers.dev",
        "https://user:pass@cairn.example.workers.dev",
        "https://cairn.example.workers.dev?token=1",
        "https://cairn.example.workers.dev#frag",
        "https://cairn.example.workers.dev/a b",
        "https://cairn.example.workers.dev/\r\n",
        "https://cairn.example.workers.dev/../secret",
        &format!("https://cairn.example.workers.dev/{}", "a".repeat(500)),
    ] {
        assert_eq!(
            validate_update_feed_url(bad_url).unwrap_err().code(),
            "INVALID_INPUT",
            "expected rejection for `{bad_url}`"
        );
    }

    // 4. SettingsRepo roundtrip & normalization
    let store = Store::open_in_memory().unwrap();
    let configured = AppSettings {
        auto_check_updates: false,
        update_channel: "BETA".to_string(),
        update_feed_url: Some("https://cairn.example.workers.dev/".to_string()),
        skipped_update_version: Some(" 0.2.0-beta.1 ".to_string()),
        ..AppSettings::default()
    };
    store.settings().set(&configured).unwrap();
    let loaded = store.settings().get().unwrap();
    assert!(!loaded.auto_check_updates);
    assert_eq!(loaded.update_channel, "beta");
    assert_eq!(
        loaded.update_feed_url.as_deref(),
        Some("https://cairn.example.workers.dev")
    );
    assert_eq!(
        loaded.skipped_update_version.as_deref(),
        Some("0.2.0-beta.1")
    );

    // Invalid feed URL or overlong skipped version rejected on set()
    let bad_feed = AppSettings {
        update_feed_url: Some("http://insecure.local".to_string()),
        ..AppSettings::default()
    };
    assert_eq!(
        store.settings().set(&bad_feed).unwrap_err().code(),
        "INVALID_INPUT"
    );

    let bad_skip = AppSettings {
        skipped_update_version: Some("1.0.0\n".to_string()),
        ..AppSettings::default()
    };
    assert_eq!(
        store.settings().set(&bad_skip).unwrap_err().code(),
        "INVALID_INPUT"
    );
}

#[test]
fn round6_ai_settings_backwards_compat_validation_and_keychain_slots() {
    // 1. Backwards-compatible deserialization of legacy app_settings_v1 JSON without `"ai"`
    let legacy: AppSettings = serde_json::from_str(
        r#"{"air_gapped":false,"default_page_size":200,"theme":"dark","locale":"en","auto_check_updates":true,"update_channel":"stable"}"#,
    )
    .unwrap();
    assert_eq!(legacy.ai, AiSettings::default());
    assert_eq!(legacy.ai.provider, "anthropic");
    assert_eq!(legacy.ai.model, "");
    assert_eq!(legacy.ai.base_url, None);
    assert_eq!(legacy.ai.aws_region, "us-east-1");
    assert_eq!(legacy.ai.aws_access_key_id, None);
    assert_eq!(legacy.ai.max_tokens, 2048);
    assert!(legacy.ai.include_schema_context);

    // 2. Provider normalization & validation
    assert_eq!(
        SUPPORTED_AI_PROVIDERS,
        &[
            "anthropic",
            "openai",
            "gemini",
            "bedrock",
            "openai_compatible"
        ]
    );
    for (input, expected) in [
        ("anthropic", "anthropic"),
        (" OpenAI ", "openai"),
        ("GEMINI", "gemini"),
        ("Bedrock", "bedrock"),
        ("openai_compatible", "openai_compatible"),
    ] {
        assert_eq!(normalize_ai_provider(input).unwrap(), expected);
    }
    assert_eq!(
        normalize_ai_provider("unknown-llm").unwrap_err().code(),
        "INVALID_INPUT"
    );

    // 3. AI base URL validation: HTTPS remote ok, HTTP loopback ok, HTTP remote / creds / query / control rejected
    assert_eq!(
        validate_ai_base_url("https://openrouter.ai/api/v1/").unwrap(),
        "https://openrouter.ai/api/v1"
    );
    assert_eq!(
        validate_ai_base_url("http://127.0.0.1:11434/v1/").unwrap(),
        "http://127.0.0.1:11434/v1"
    );
    assert_eq!(
        validate_ai_base_url("http://localhost:11434/v1").unwrap(),
        "http://localhost:11434/v1"
    );
    assert_eq!(
        validate_ai_base_url("http://[::1]:11434/v1///").unwrap(),
        "http://[::1]:11434/v1"
    );
    for bad_url in [
        "http://api.openai.com/v1",
        "http://192.168.1.10:11434/v1",
        "http://0.0.0.0:11434/v1",
        "https://user:pass@api.openai.com/v1",
        "http://user:pass@127.0.0.1:11434/v1",
        "https://api.openai.com/v1?api_key=leak",
        "https://api.openai.com/v1#frag",
        "https://api.openai.com/v1\r\n",
        "https://api.openai.com/v1/../admin",
        "ftp://127.0.0.1:11434/v1",
        &format!("https://gateway.example.com/{}", "a".repeat(500)),
    ] {
        assert_eq!(
            validate_ai_base_url(bad_url).unwrap_err().code(),
            "INVALID_INPUT",
            "expected rejection for `{bad_url}`"
        );
    }

    // 4. AWS region validation
    assert_eq!(normalize_ai_aws_region("us-east-1").unwrap(), "us-east-1");
    assert_eq!(
        normalize_ai_aws_region(" ap-northeast-1 ").unwrap(),
        "ap-northeast-1"
    );
    for bad_region in [
        "",
        "US-EAST-1",
        "us_east_1",
        "-us-east-1",
        "us-east-1-",
        "us-east-1/evil",
        &"a".repeat(33),
    ] {
        assert_eq!(
            normalize_ai_aws_region(bad_region).unwrap_err().code(),
            "INVALID_INPUT",
            "expected region rejection for `{bad_region}`"
        );
    }

    // 5. SettingsRepo persistence, camelCase serialization, clamping & rejection of invalid fields
    let store = Store::open_in_memory().unwrap();
    let custom = AppSettings {
        ai: AiSettings {
            provider: "BEDROCK".to_string(),
            model: "  us.anthropic.claude-sonnet-4-20250514-v1:0  ".to_string(),
            base_url: Some("https://vpce.bedrock.internal:8443/".to_string()),
            aws_region: "ap-northeast-1".to_string(),
            aws_access_key_id: Some(" AKIAIOSFODNN7EXAMPLE ".to_string()),
            max_tokens: 99_999,
            include_schema_context: false,
        },
        ..AppSettings::default()
    };
    store.settings().set(&custom).unwrap();
    let loaded = store.settings().get().unwrap();
    assert_eq!(loaded.ai.provider, "bedrock");
    assert_eq!(
        loaded.ai.model,
        "us.anthropic.claude-sonnet-4-20250514-v1:0"
    );
    assert_eq!(
        loaded.ai.base_url.as_deref(),
        Some("https://vpce.bedrock.internal:8443")
    );
    assert_eq!(loaded.ai.aws_region, "ap-northeast-1");
    assert_eq!(
        loaded.ai.aws_access_key_id.as_deref(),
        Some("AKIAIOSFODNN7EXAMPLE")
    );
    assert_eq!(loaded.ai.max_tokens, 8192);
    assert!(!loaded.ai.include_schema_context);

    // Lower clamp check
    let mut low_tokens = loaded.clone();
    low_tokens.ai.max_tokens = 10;
    store.settings().set(&low_tokens).unwrap();
    assert_eq!(store.settings().get().unwrap().ai.max_tokens, 256);

    // Verify camelCase keys in serialized AiSettings JSON and absence of any secret fields
    let ai_json = serde_json::to_string(&loaded.ai).unwrap();
    assert!(ai_json.contains("\"baseUrl\""), "{ai_json}");
    assert!(ai_json.contains("\"awsRegion\""), "{ai_json}");
    assert!(ai_json.contains("\"awsAccessKeyId\""), "{ai_json}");
    assert!(ai_json.contains("\"maxTokens\""), "{ai_json}");
    assert!(ai_json.contains("\"includeSchemaContext\""), "{ai_json}");
    assert!(!ai_json.contains("apiKey"), "{ai_json}");
    assert!(!ai_json.contains("awsSecretAccessKey"), "{ai_json}");
    assert!(!ai_json.contains("awsSessionToken"), "{ai_json}");

    // Invalid model / access key / remote HTTP rejected on set()
    let mut bad_http = AppSettings::default();
    bad_http.ai.base_url = Some("http://remote.example.com/v1".to_string());
    assert_eq!(
        store.settings().set(&bad_http).unwrap_err().code(),
        "INVALID_INPUT"
    );

    let mut bad_key_id = AppSettings::default();
    bad_key_id.ai.aws_access_key_id = Some("AKIA WITH SPACE".to_string());
    assert_eq!(
        store.settings().set(&bad_key_id).unwrap_err().code(),
        "INVALID_INPUT"
    );

    let mut bad_model = AppSettings::default();
    bad_model.ai.model = "m".repeat(129);
    assert_eq!(
        store.settings().set(&bad_model).unwrap_err().code(),
        "INVALID_INPUT"
    );

    // 6. Keyring account keys for all 3 AI CredentialKind slots
    let pid = Uuid::new_v4();
    assert_eq!(
        KeyringCredentialProvider::account_key(pid, CredentialKind::AiApiKey),
        format!("{pid}:ai_api_key")
    );
    assert_eq!(
        KeyringCredentialProvider::account_key(pid, CredentialKind::AiAwsSecretKey),
        format!("{pid}:ai_aws_secret_key")
    );
    assert_eq!(
        KeyringCredentialProvider::account_key(pid, CredentialKind::AiAwsSessionToken),
        format!("{pid}:ai_aws_session_token")
    );
}
