use cairn_core::{
    split_statements, CairnError, CredentialKind, CredentialProvider, DefaultSafetyPolicy,
    DocumentOpKind, EngineId, EnvironmentTag, ExecutionContext, ExecutionIntent,
    MemoryCredentialProvider, PolicyDecision, PreExecutionPolicy, Redactor, SecretString,
    SqlDialect,
};
use uuid::Uuid;

#[tokio::test]
async fn policy_enforces_read_only_and_production_safety_for_sql() {
    let policy = DefaultSafetyPolicy::new();
    let profile_id = Uuid::new_v4();

    // 1. Read-only denies INSERT
    let ro_ctx = ExecutionContext::new(profile_id, EnvironmentTag::Development, true);
    let insert_sql = "INSERT INTO users(name) VALUES ('alice')";
    let decision = policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: ro_ctx,
            engine: EngineId::Sqlite,
            sql: insert_sql.to_string(),
            statements: split_statements(insert_sql, SqlDialect::Sqlite),
        })
        .await
        .unwrap();
    assert!(matches!(decision, PolicyDecision::Deny { .. }));

    // 2. Development UPDATE without WHERE requires confirmation
    let dev_ctx = ExecutionContext::new(profile_id, EnvironmentTag::Development, false);
    let unsafe_update = "UPDATE users SET active = 0";
    let decision2 = policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: dev_ctx.clone(),
            engine: EngineId::Sqlite,
            sql: unsafe_update.to_string(),
            statements: split_statements(unsafe_update, SqlDialect::Sqlite),
        })
        .await
        .unwrap();
    assert!(matches!(
        decision2,
        PolicyDecision::RequireConfirmation { .. }
    ));

    // 3. Confirmed dangerous UPDATE passes in Development
    let confirmed_ctx = dev_ctx.with_confirmed_dangerous(true);
    let decision3 = policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: confirmed_ctx,
            engine: EngineId::Sqlite,
            sql: unsafe_update.to_string(),
            statements: split_statements(unsafe_update, SqlDialect::Sqlite),
        })
        .await
        .unwrap();
    assert_eq!(decision3, PolicyDecision::Allow);

    // 4. Production write WITH WHERE still requires confirmation unless confirmed
    let prod_ctx = ExecutionContext::new(profile_id, EnvironmentTag::Production, false);
    let scoped_update = "UPDATE users SET active = 0 WHERE id = 1";
    let decision4 = policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: prod_ctx,
            engine: EngineId::Postgres,
            sql: scoped_update.to_string(),
            statements: split_statements(scoped_update, SqlDialect::Postgres),
        })
        .await
        .unwrap();
    assert!(matches!(
        decision4,
        PolicyDecision::RequireConfirmation { .. }
    ));
}

#[tokio::test]
async fn policy_guards_document_and_redis_keys_operations() {
    let policy = DefaultSafetyPolicy::new();
    let profile_id = Uuid::new_v4();

    // Document: read-only blocks DeleteMany
    let ro_ctx = ExecutionContext::new(profile_id, EnvironmentTag::Production, true);
    let doc_decision = policy
        .evaluate(&ExecutionIntent::DocumentOperation {
            context: ro_ctx.clone(),
            engine: EngineId::MongoDb,
            database: "app".to_string(),
            collection: "orders".to_string(),
            operation: DocumentOpKind::DeleteMany,
            empty_filter: true,
        })
        .await
        .unwrap();
    assert!(matches!(doc_decision, PolicyDecision::Deny { .. }));

    // Redis: KEYS * is denied in read-only and requires confirmation in read-write
    let kv_ro = policy
        .evaluate(&ExecutionIntent::KeyValueCommand {
            context: ro_ctx,
            engine: EngineId::Redis,
            command: vec!["KEYS".to_string(), "*".to_string()],
        })
        .await
        .unwrap();
    assert!(matches!(kv_ro, PolicyDecision::Deny { .. }));

    let rw_dev = ExecutionContext::new(profile_id, EnvironmentTag::Development, false);
    let kv_keys_rw = policy
        .evaluate(&ExecutionIntent::KeyValueCommand {
            context: rw_dev.clone(),
            engine: EngineId::Redis,
            command: vec!["KEYS".to_string(), "*".to_string()],
        })
        .await
        .unwrap();
    assert!(matches!(
        kv_keys_rw,
        PolicyDecision::RequireConfirmation { .. }
    ));

    // Redis: SCAN is allowed in read-only
    let kv_scan_ro = policy
        .evaluate(&ExecutionIntent::KeyValueCommand {
            context: ExecutionContext::new(profile_id, EnvironmentTag::Production, true),
            engine: EngineId::Valkey,
            command: vec![
                "SCAN".to_string(),
                "0".to_string(),
                "COUNT".to_string(),
                "100".to_string(),
            ],
        })
        .await
        .unwrap();
    assert_eq!(kv_scan_ro, PolicyDecision::Allow);
}

#[tokio::test]
async fn secret_string_and_redactor_mask_sensitive_data() {
    let secret = SecretString::new("super-secret-value-123");
    assert_eq!(format!("{secret}"), "[REDACTED]");
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert_eq!(secret.expose(), "super-secret-value-123");

    let provider = MemoryCredentialProvider::new();
    let pid = Uuid::new_v4();
    provider
        .store_secret(pid, CredentialKind::DatabasePassword, secret.clone())
        .await
        .unwrap();
    let resolved = provider
        .resolve_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap();
    assert_eq!(
        resolved.as_ref().map(SecretString::expose),
        Some("super-secret-value-123")
    );
    provider
        .delete_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap();
    assert!(provider
        .resolve_secret(pid, CredentialKind::DatabasePassword)
        .await
        .unwrap()
        .is_none());

    let raw = "connect postgres://admin:MyP@ssw0rd!@db.internal:5432/prod password='top secret' Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.abc.def";
    let redacted = Redactor::redact(raw);
    assert!(!redacted.contains("MyP@ssw0rd!"));
    assert!(!redacted.contains("top secret"));
    assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
    assert!(redacted.contains("postgres://admin:[REDACTED]@db.internal:5432/prod"));
    assert!(redacted.contains("password='[REDACTED]'"));
    assert!(redacted.contains("Bearer [REDACTED]"));

    let pem = "key=-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY----- end";
    let redacted_pem = Redactor::redact(pem);
    assert!(!redacted_pem.contains("AAAAb3BlbnNzaC1rZXktdjE="));
    assert!(redacted_pem.contains("[REDACTED]"));

    let err = CairnError::auth_failed("failed for postgres://u:s3cr3t@localhost/db");
    assert!(!err.to_string().contains("s3cr3t"));
    assert!(err.to_string().contains("[REDACTED]"));
}
