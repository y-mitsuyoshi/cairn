use std::collections::HashSet;

use async_trait::async_trait;
use cairn_core::{
    all_credential_kinds, split_statements, CairnError, CairnResult, CollectionMeta,
    CredentialKind, CredentialProvider, DefaultSafetyPolicy, DocumentDriver,
    DocumentExecutionOutcome, DocumentOpKind, DocumentQuerySpec, EngineId, EnvironmentTag,
    ExecutionContext, ExecutionIntent, KeyValueDriver, KvCommandOutcome, KvScanPage, KvTopology,
    KvValueEntry, KvValueType, MemoryCredentialProvider, Paradigm, PolicyDecision,
    PreExecutionPolicy, Redactor, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SecretString, SqlDialect,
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
async fn policy_enforces_redis_cluster_sentinel_subcommands_and_dangerous_commands() {
    let policy = DefaultSafetyPolicy::new();
    let pid = Uuid::new_v4();
    let prod_ro = ExecutionContext::new(pid, EnvironmentTag::Production, true);
    let prod_rw = ExecutionContext::new(pid, EnvironmentTag::Production, false);
    let dev_rw = ExecutionContext::new(pid, EnvironmentTag::Development, false);

    // Read-only CLUSTER and SENTINEL inspection subcommands are allowed even in Production RO.
    for cmd in [
        vec!["CLUSTER", "INFO"],
        vec!["CLUSTER", "NODES"],
        vec!["CLUSTER", "SLOTS"],
        vec!["CLUSTER", "SHARDS"],
        vec!["CLUSTER", "KEYSLOT", "user:1"],
        vec!["SENTINEL", "MASTERS"],
        vec!["SENTINEL", "REPLICAS", "mymaster"],
        vec!["SENTINEL", "CKQUORUM", "mymaster"],
    ] {
        let dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Redis,
                command: cmd.iter().map(|s| s.to_string()).collect(),
            })
            .await
            .unwrap();
        assert_eq!(dec, PolicyDecision::Allow, "expected Allow for {cmd:?}");
    }

    // Mutating CLUSTER/SENTINEL subcommands and dangerous commands are DENIED in RO and
    // REQUIRE CONFIRMATION in both Dev RW and Prod RW.
    for cmd in [
        vec!["CLUSTER", "RESET"],
        vec!["CLUSTER", "FAILOVER"],
        vec!["CLUSTER", "FLUSHSLOTS"],
        vec!["CLUSTER"],
        vec!["SENTINEL", "FAILOVER", "mymaster"],
        vec!["SENTINEL", "RESET", "*"],
        vec!["SENTINEL", "SET", "mymaster", "quorum", "1"],
        vec!["EVAL", "return 1", "0"],
        vec!["EVALSHA", "deadbeef", "0"],
        vec!["FCALL", "myfunc", "0"],
        vec!["SCRIPT", "FLUSH"],
        vec!["ACL", "SETUSER", "alice", "on"],
        vec!["SWAPDB", "0", "1"],
        vec!["RESTORE", "k", "0", "payload"],
        vec!["MIGRATE", "127.0.0.1", "6379", "k", "0", "5000"],
        vec!["BGSAVE"],
        vec!["BGREWRITEAOF"],
    ] {
        let command: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();

        let dec_ro = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Valkey,
                command: command.clone(),
            })
            .await
            .unwrap();
        assert!(
            matches!(dec_ro, PolicyDecision::Deny { .. }),
            "expected Deny in RO for {cmd:?}, got {dec_ro:?}"
        );

        let dec_dev = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_rw.clone(),
                engine: EngineId::Valkey,
                command: command.clone(),
            })
            .await
            .unwrap();
        assert!(
            matches!(dec_dev, PolicyDecision::RequireConfirmation { .. }),
            "expected RequireConfirmation in Dev RW for {cmd:?}, got {dec_dev:?}"
        );

        let dec_prod = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_rw.clone(),
                engine: EngineId::Valkey,
                command,
            })
            .await
            .unwrap();
        assert!(
            matches!(dec_prod, PolicyDecision::RequireConfirmation { .. }),
            "expected RequireConfirmation in Prod RW for {cmd:?}, got {dec_prod:?}"
        );
    }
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

#[test]
fn redactor_covers_sql_redis_headers_multiline_escaped_quotes_uri_and_pgp() {
    // 1. SQL PASSWORD / IDENTIFIED BY / SECRET (with doubled SQL quotes and multiline whitespace)
    let pg_sql = "ALTER USER alice WITH PASSWORD\n  'sup''er_secret_pw';";
    let r_pg = Redactor::redact(pg_sql);
    assert!(!r_pg.contains("sup''er_secret_pw"));
    assert!(!r_pg.contains("er_secret_pw"));
    assert!(r_pg.contains("PASSWORD\n  '[REDACTED]'"));

    let mysql_sql = "CREATE USER 'bob'@'%' IDENTIFIED WITH caching_sha2_password BY 'my''mysql_pw'";
    let r_mysql = Redactor::redact(mysql_sql);
    assert!(!r_mysql.contains("mysql_pw"));
    assert!(r_mysql.contains("BY '[REDACTED]'"));

    let secret_sql = "CREATE SECRET 'vault_top_secret'";
    let r_secret = Redactor::redact(secret_sql);
    assert!(!r_secret.contains("vault_top_secret"));
    assert!(r_secret.contains("SECRET '[REDACTED]'"));

    // Regular SQL referencing `auth` table or `password` column name must NOT be corrupted.
    let benign_sql = "SELECT password FROM auth WHERE id = 1";
    assert_eq!(Redactor::redact(benign_sql), benign_sql);

    // 2. Redis AUTH, CONFIG SET requirepass, ACL SETUSER
    let r_auth1 = Redactor::redact("AUTH my_redis_pass");
    assert_eq!(r_auth1, "AUTH [REDACTED]");

    let r_auth2 = Redactor::redact("AUTH alice my_redis_pass");
    assert_eq!(r_auth2, "AUTH alice [REDACTED]");

    let r_cfg = Redactor::redact("CONFIG SET requirepass super_requirepass");
    assert_eq!(r_cfg, "CONFIG SET requirepass [REDACTED]");

    let r_acl = Redactor::redact("ACL SETUSER alice on >AclSecret99 ~* +@all");
    assert!(!r_acl.contains("AclSecret99"));
    assert!(r_acl.contains(">[REDACTED]"));

    // 3. Hyphenated headers, AWS keys, multiline JSON, multi-space Bearer, SQL '' escape in KV
    let headers = r#"x-api-key: KeyAlpha123 api-key=KeyBeta456 client-secret: CsGamma789 access-token: AtDelta000 aws_secret_access_key=AwsSec111 aws_session_token=AwsTok222 "authorization": "RawAuth333""#;
    let r_hdr = Redactor::redact(headers);
    for leaked in [
        "KeyAlpha123",
        "KeyBeta456",
        "CsGamma789",
        "AtDelta000",
        "AwsSec111",
        "AwsTok222",
        "RawAuth333",
    ] {
        assert!(!r_hdr.contains(leaked), "leaked {leaked} in: {r_hdr}");
    }

    let multiline =
        "{\n  \"password\":\n    \"multi_line_secret\",\n  \"token\":\t\"tab_secret\"\n}";
    let r_ml = Redactor::redact(multiline);
    assert!(!r_ml.contains("multi_line_secret"));
    assert!(!r_ml.contains("tab_secret"));

    let multi_bearer =
        "Authorization: Bearer   multi_space_jwt_token\nAuthorization: Bearer\ttab_jwt_token";
    let r_mb = Redactor::redact(multi_bearer);
    assert!(!r_mb.contains("multi_space_jwt_token"));
    assert!(!r_mb.contains("tab_jwt_token"));
    assert!(r_mb.contains("Bearer   [REDACTED]"));
    assert!(r_mb.contains("Bearer\t[REDACTED]"));

    let kv_sq = "password='a''b_tail' host=localhost";
    let r_kv_sq = Redactor::redact(kv_sq);
    assert!(!r_kv_sq.contains("b_tail"));
    assert_eq!(r_kv_sq, "password='[REDACTED]' host=localhost");

    // 4. URI passwords containing `)` / `'` / `"` before `@`
    let weird_uri = r#"(postgres://admin:p'a)ss"word@db.internal:5432/prod)"#;
    let r_uri = Redactor::redact(weird_uri);
    assert!(!r_uri.contains("p'a)ss"));
    assert!(!r_uri.contains("word"));
    assert_eq!(r_uri, "(postgres://admin:[REDACTED]@db.internal:5432/prod)");

    // 5. PGP PRIVATE KEY BLOCK
    let pgp = "before -----BEGIN PGP PRIVATE KEY BLOCK-----\nVersion: GnuPG\nSecretMaterial==\n-----END PGP PRIVATE KEY BLOCK----- after";
    let r_pgp = Redactor::redact(pgp);
    assert!(!r_pgp.contains("SecretMaterial"));
    assert_eq!(r_pgp, "before [REDACTED] after");
}

#[test]
fn all_credential_kinds_covers_all_nine_variants() {
    let kinds = all_credential_kinds();
    assert_eq!(kinds.len(), 17);
    assert_eq!(kinds, CredentialKind::ALL);
    let unique: HashSet<CredentialKind> = kinds.iter().copied().collect();
    assert_eq!(unique.len(), 17);
    assert!(unique.contains(&CredentialKind::AiApiKey));
    assert!(unique.contains(&CredentialKind::AiAwsSecretKey));
    assert!(unique.contains(&CredentialKind::AiAwsSessionToken));
    assert!(unique.contains(&CredentialKind::AwsAccessKeyId));
    assert!(unique.contains(&CredentialKind::AwsSecretAccessKey));
    assert!(unique.contains(&CredentialKind::AwsSessionToken));
    assert!(unique.contains(&CredentialKind::GcpServiceAccountJson));
    assert!(unique.contains(&CredentialKind::AzureClientSecret));
    assert!(unique.contains(&CredentialKind::AzureRefreshToken));
    assert!(unique.contains(&CredentialKind::SnowflakePrivateKeyPem));
    assert!(unique.contains(&CredentialKind::CosmosMasterKey));
    for &kind in kinds {
        let s = kind.as_str();
        assert_eq!(kind.to_string(), s);
        assert_eq!(s.parse::<CredentialKind>().unwrap(), kind);
    }
    assert_eq!(CredentialKind::AiApiKey.as_str(), "ai_api_key");
    assert_eq!(CredentialKind::AiAwsSecretKey.as_str(), "ai_aws_secret_key");
    assert_eq!(
        CredentialKind::AiAwsSessionToken.as_str(),
        "ai_aws_session_token"
    );
}

struct StubDriver;

#[async_trait]
impl RelationalDriver for StubDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Ansi
    }
    async fn introspect_schema(&self, _ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        Ok(RelationalSchema { namespaces: vec![] })
    }
    async fn execute_query(
        &self,
        _ctx: &ExecutionContext,
        _sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        Ok(RelationalExecutionOutcome::Affected {
            rows_affected: 0,
            elapsed_ms: 0,
        })
    }
    async fn cancel_query(&self, _request_id: Uuid) -> CairnResult<()> {
        Ok(())
    }
}

#[async_trait]
impl DocumentDriver for StubDriver {
    async fn list_collections(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        Ok(vec![])
    }
    async fn execute_find(
        &self,
        _ctx: &ExecutionContext,
        _spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        Err(CairnError::unsupported("stub"))
    }
    async fn cancel_operation(&self, _request_id: Uuid) -> CairnResult<()> {
        Ok(())
    }
}

#[async_trait]
impl KeyValueDriver for StubDriver {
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
            keys: vec![],
        })
    }
    async fn get_value(&self, _ctx: &ExecutionContext, _key: &str) -> CairnResult<KvValueEntry> {
        Err(CairnError::unsupported("stub"))
    }
    async fn execute_command(
        &self,
        _ctx: &ExecutionContext,
        _command: &[String],
    ) -> CairnResult<KvCommandOutcome> {
        Err(CairnError::unsupported("stub"))
    }
}

#[tokio::test]
async fn default_trait_methods_return_unsupported() {
    let stub = StubDriver;
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);

    assert_eq!(
        stub.get_table_ddl(&ctx, None, "t")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.set_read_only(true).await.unwrap_err().code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as RelationalDriver>::list_databases(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as RelationalDriver>::switch_database(&stub, "db")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as RelationalDriver>::list_processes(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as RelationalDriver>::kill_process(&stub, &ctx, "1")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as RelationalDriver>::server_metrics(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.explain_structured(&ctx, "SELECT 1", false)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as DocumentDriver>::list_databases(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert!(stub
        .list_collections_in_database(&ctx, Some("analytics"))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        <StubDriver as DocumentDriver>::switch_database(&stub, "analytics")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.insert_documents_batch(&ctx, "db", "c", &["{}".to_string()])
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as DocumentDriver>::list_processes(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as DocumentDriver>::kill_process(&stub, &ctx, "1")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as DocumentDriver>::server_metrics(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.execute_aggregate(&ctx, "db", "c", "[]", None)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.insert_document(&ctx, "db", "c", "{}")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.replace_document(&ctx, "db", "c", "{}", "{}")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.delete_document(&ctx, "db", "c", "{}")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.set_value(&ctx, "k", KvValueType::String, "\"v\"", None)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.update_ttl(&ctx, "k", Some(60))
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.delete_keys(&ctx, &["k".to_string()])
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    let scan_page = stub
        .scan_keys_with_token(&ctx, Some("0"), None, 50, ":")
        .await
        .unwrap();
    assert_eq!(scan_page.next_cursor, 0);
    assert_eq!(scan_page.next_cursor_token, None);
    assert_eq!(
        stub.scan_keys_with_token(&ctx, Some("bad-token"), None, 50, ":")
            .await
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    assert_eq!(
        stub.select_database(&ctx, 1).await.unwrap_err().code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        stub.list_clients(&ctx).await.unwrap_err().code(),
        "UNSUPPORTED"
    );
    assert_eq!(
        <StubDriver as KeyValueDriver>::server_metrics(&stub, &ctx)
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
}

#[test]
fn redactor_covers_round2_credential_keys_camelcase_redis_hello_migrate_and_pg_dollar_passwords() {
    let payload = r#"{
        "database_password": "DbPw1",
        "api_token": "ApiTok2",
        "ssh_password": "SshPw3",
        "ssh_private_key": "SshKey4",
        "ssh_passphrase": "SshPhrase5",
        "cloud_credential": "CloudCred6",
        "accessToken": "AccTok7",
        "refreshToken": "RefTok8",
        "clientSecret": "CliSec9",
        "privateKey": "PrivKey10",
        "apiToken": "CamelApiTok11",
        "dbPassword": "CamelDbPw12",
        "DBPassword": "AcronymDbPw13",
        "APIToken": "AcronymApiTok14",
        "tlsClientKeyPem": "RawPemMat15",
        "custom_secret": "SufSec16"
    }"#;
    let redacted = Redactor::redact(payload);
    for secret in [
        "DbPw1",
        "ApiTok2",
        "SshPw3",
        "SshKey4",
        "SshPhrase5",
        "CloudCred6",
        "AccTok7",
        "RefTok8",
        "CliSec9",
        "PrivKey10",
        "CamelApiTok11",
        "CamelDbPw12",
        "AcronymDbPw13",
        "AcronymApiTok14",
        "RawPemMat15",
        "SufSec16",
    ] {
        assert!(!redacted.contains(secret), "leaked {secret} in {redacted}");
    }

    let hello = Redactor::redact("HELLO 3 AUTH alice SuperHelloPass SETNAME cairn");
    assert!(!hello.contains("SuperHelloPass"));
    assert_eq!(hello, "HELLO 3 AUTH alice [REDACTED] SETNAME cairn");

    let migrate1 = Redactor::redact("MIGRATE 10.0.0.1 6379 mykey 0 5000 COPY AUTH MigSecret1");
    assert!(!migrate1.contains("MigSecret1"));
    assert!(migrate1.contains("AUTH [REDACTED]"));

    let migrate2 =
        Redactor::redact("MIGRATE 10.0.0.1 6379 \"\" 0 5000 AUTH2 bob MigSecret2 KEYS k1");
    assert!(!migrate2.contains("MigSecret2"));
    assert!(migrate2.contains("AUTH2 bob [REDACTED] KEYS k1"));

    let pg_dollar = Redactor::redact("ALTER USER alice WITH PASSWORD $$dollar_pw_secret!$$;");
    assert!(!pg_dollar.contains("dollar_pw_secret"));
    assert_eq!(pg_dollar, "ALTER USER alice WITH PASSWORD $$[REDACTED]$$;");

    let pg_tagged = Redactor::redact("ALTER ROLE bob WITH PASSWORD $pw$my'secret;pw$pw$;");
    assert!(!pg_tagged.contains("my'secret;pw"));
    assert_eq!(
        pg_tagged,
        "ALTER ROLE bob WITH PASSWORD $pw$[REDACTED]$pw$;"
    );
}

#[tokio::test]
async fn policy_allows_safe_redis_diagnostic_subcommands_and_blocks_mutators_in_ro() {
    let policy = DefaultSafetyPolicy::new();
    let pid = Uuid::new_v4();
    let prod_ro = ExecutionContext::new(pid, EnvironmentTag::Production, true);
    let dev_rw = ExecutionContext::new(pid, EnvironmentTag::Development, false);

    for safe_cmd in [
        vec!["SELECT", "2"],
        vec!["ROLE"],
        vec!["MEMORY", "USAGE", "user:1"],
        vec!["MEMORY", "STATS"],
        vec!["MEMORY", "DOCTOR"],
        vec!["CLIENT", "LIST"],
        vec!["CLIENT", "INFO"],
        vec!["CLIENT", "ID"],
        vec!["CLIENT", "GETNAME"],
        vec!["SLOWLOG", "GET", "10"],
        vec!["SLOWLOG", "LEN"],
        vec!["OBJECT", "ENCODING", "user:1"],
        vec!["OBJECT", "FREQ", "user:1"],
        vec!["OBJECT", "IDLETIME", "user:1"],
        vec!["OBJECT", "REFCOUNT", "user:1"],
    ] {
        let dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Redis,
                command: safe_cmd.iter().map(|s| s.to_string()).collect(),
            })
            .await
            .unwrap();
        assert_eq!(
            dec,
            PolicyDecision::Allow,
            "expected Allow for {safe_cmd:?}"
        );
    }

    for mutating_cmd in [
        vec!["CLIENT", "KILL", "ID", "1"],
        vec!["MEMORY", "PURGE"],
        vec!["SLOWLOG", "RESET"],
    ] {
        let command: Vec<String> = mutating_cmd.iter().map(|s| s.to_string()).collect();
        let ro_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Valkey,
                command: command.clone(),
            })
            .await
            .unwrap();
        assert!(
            matches!(ro_dec, PolicyDecision::Deny { .. }),
            "expected Deny in RO for {mutating_cmd:?}"
        );

        let rw_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_rw.clone(),
                engine: EngineId::Valkey,
                command,
            })
            .await
            .unwrap();
        assert!(
            matches!(rw_dec, PolicyDecision::RequireConfirmation { .. }),
            "expected RequireConfirmation for {mutating_cmd:?}"
        );
    }
}

#[test]
fn round4_h5_m6_redactor_uri_slashes_pg_prefixed_redis_multipair_and_new_auth_headers() {
    // H5: URI passwords containing `/`, `?`, `#` must never bypass redaction
    let tricky_uri =
        "connect failed: postgres://admin:p/a?s#word@db.prod.internal:5432/app?sslmode=require";
    let redacted_uri = Redactor::redact(tricky_uri);
    assert!(!redacted_uri.contains("p/a?s#word"), "{redacted_uri}");
    assert!(
        redacted_uri
            .contains("postgres://admin:[REDACTED]@db.prod.internal:5432/app?sslmode=require"),
        "{redacted_uri}"
    );
    assert!(Redactor::contains_uri_credentials(tricky_uri));
    assert!(!Redactor::contains_uri_credentials(
        "https://example.com/path?x=1"
    ));

    // PEM detection & secret key classifier
    assert!(Redactor::contains_pem_private_key(
        "-----BEGIN PRIVATE KEY-----\nMIIE...\n-----END PRIVATE KEY-----"
    ));
    assert!(!Redactor::contains_pem_private_key(
        "-----BEGIN CERTIFICATE-----\nMIIB...\n-----END CERTIFICATE-----"
    ));
    assert!(Redactor::is_secret_key("X-ClickHouse-Key"));
    assert!(Redactor::is_secret_key("X-Amz-Security-Token"));
    assert!(Redactor::is_secret_key("X-Api-Key"));
    assert!(Redactor::is_secret_key("awsSecretAccessKey"));
    assert!(!Redactor::is_secret_key("folder"));

    // M6: PostgreSQL prefixed string literals after PASSWORD
    for sql in [
        r"ALTER USER alice WITH PASSWORD E'sec\'ret_pg1';",
        "ALTER USER bob WITH PASSWORD U&'uni_secret_pg2';",
        "ALTER USER carol WITH PASSWORD N'nat_secret_pg3';",
    ] {
        let out = Redactor::redact(sql);
        assert!(!out.contains("ret_pg1"), "{out}");
        assert!(!out.contains("uni_secret_pg2"), "{out}");
        assert!(!out.contains("nat_secret_pg3"), "{out}");
        assert!(out.contains("[REDACTED]"), "{out}");
    }

    // M6: Redis 7+ multi-pair CONFIG SET must redact ALL secret pairs
    let redis_multi =
        r#"CONFIG SET maxmemory 1gb requirepass TopSecret1 masterauth TopSecret2 save """#;
    let r_redis = Redactor::redact(redis_multi);
    assert!(!r_redis.contains("TopSecret1"), "{r_redis}");
    assert!(!r_redis.contains("TopSecret2"), "{r_redis}");
    assert!(
        r_redis.contains("requirepass [REDACTED] masterauth [REDACTED]"),
        "{r_redis}"
    );

    // M6 / #135: ApiKey, AWS4-HMAC-SHA256, X-ClickHouse-Key, X-Amz-Security-Token
    let headers = concat!(
        "Authorization: ApiKey es_api_secret_999\n",
        "Authorization: AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20150830/us-east-1/dynamodb/aws4_request, SignedHeaders=host;x-amz-date, Signature=abcdef123456\n",
        "X-ClickHouse-Key: ch_key_secret_777\n",
        "X-Amz-Security-Token: IQoJb3JpZ2luX2VjSecretToken\n",
        "X-Api-Key: generic_api_key_888"
    );
    let r_hdr = Redactor::redact(headers);
    for leaked in [
        "es_api_secret_999",
        "AKIAIOSFODNN7EXAMPLE",
        "abcdef123456",
        "ch_key_secret_777",
        "IQoJb3JpZ2luX2VjSecretToken",
        "generic_api_key_888",
    ] {
        assert!(!r_hdr.contains(leaked), "leaked `{leaked}` in:\n{r_hdr}");
    }
}

#[tokio::test]
async fn round4_m6_kv_dangerous_commands_and_memcached_engine_policy() {
    let policy = DefaultSafetyPolicy::new();
    let pid = Uuid::new_v4();
    let dev_ro = ExecutionContext::new(pid, EnvironmentTag::Development, true);
    let dev_rw = ExecutionContext::new(pid, EnvironmentTag::Development, false);
    let prod_rw = ExecutionContext::new(pid, EnvironmentTag::Production, false);

    // New dangerous Redis/Valkey commands must be denied in RO and require confirmation in Dev RW
    for cmd in [
        vec!["MODULE", "LOAD", "/tmp/evil.so"],
        vec!["FUNCTION", "LOAD", "return 1"],
        vec!["SAVE"],
        vec!["FAILOVER"],
        vec!["EVAL_RO", "return 1", "0"],
        vec!["EVALSHA_RO", "deadbeef", "0"],
        vec!["FCALL_RO", "myfn", "0"],
    ] {
        let command: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
        let ro_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_ro.clone(),
                engine: EngineId::Redis,
                command: command.clone(),
            })
            .await
            .unwrap();
        assert!(matches!(ro_dec, PolicyDecision::Deny { .. }), "{cmd:?}");

        let rw_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_rw.clone(),
                engine: EngineId::Redis,
                command,
            })
            .await
            .unwrap();
        assert!(
            matches!(rw_dec, PolicyDecision::RequireConfirmation { .. }),
            "{cmd:?}"
        );
    }

    // Memcached read-only allowlist
    for safe_mc in [
        vec!["GET", "session:1"],
        vec!["GETS", "session:1"],
        vec!["STATS", "items"],
        vec!["VERSION"],
        vec!["LRU_CRAWLER", "METADUMP", "all"],
    ] {
        let dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_ro.clone(),
                engine: EngineId::Memcached,
                command: safe_mc.iter().map(|s| s.to_string()).collect(),
            })
            .await
            .unwrap();
        assert_eq!(dec, PolicyDecision::Allow, "{safe_mc:?}");
    }

    // Memcached FLUSH_ALL requires confirmation even in Dev RW and is denied in RO
    let mc_flush: Vec<String> = vec!["FLUSH_ALL".to_string()];
    assert!(matches!(
        policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_ro.clone(),
                engine: EngineId::Memcached,
                command: mc_flush.clone(),
            })
            .await
            .unwrap(),
        PolicyDecision::Deny { .. }
    ));
    assert!(matches!(
        policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_rw.clone(),
                engine: EngineId::Memcached,
                command: mc_flush,
            })
            .await
            .unwrap(),
        PolicyDecision::RequireConfirmation { .. }
    ));

    // Memcached SET denied in RO, allowed in Dev RW, confirmation in Prod RW
    let mc_set: Vec<String> = vec!["SET".to_string(), "k".to_string(), "v".to_string()];
    assert!(matches!(
        policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_ro,
                engine: EngineId::Memcached,
                command: mc_set.clone(),
            })
            .await
            .unwrap(),
        PolicyDecision::Deny { .. }
    ));
    assert_eq!(
        policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: dev_rw,
                engine: EngineId::Memcached,
                command: mc_set.clone(),
            })
            .await
            .unwrap(),
        PolicyDecision::Allow
    );
    assert!(matches!(
        policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_rw,
                engine: EngineId::Memcached,
                command: mc_set,
            })
            .await
            .unwrap(),
        PolicyDecision::RequireConfirmation { .. }
    ));
}

#[tokio::test]
async fn round4_engine_id_paradigm_dialects_and_default_get_table_info() {
    assert_eq!(EngineId::CockroachDb.paradigm(), Paradigm::Relational);
    assert_eq!(
        EngineId::CockroachDb.default_dialect(),
        Some(SqlDialect::Postgres)
    );
    assert_eq!(
        EngineId::Redshift.default_dialect(),
        Some(SqlDialect::Postgres)
    );
    assert_eq!(
        EngineId::ClickHouse.default_dialect(),
        Some(SqlDialect::ClickHouse)
    );
    assert_eq!(
        EngineId::BigQuery.default_dialect(),
        Some(SqlDialect::BigQuery)
    );
    assert_eq!(EngineId::Libsql.default_dialect(), Some(SqlDialect::Sqlite));
    assert_eq!(EngineId::Cassandra.default_dialect(), Some(SqlDialect::Cql));
    assert_eq!(
        EngineId::SqlServer.default_dialect(),
        Some(SqlDialect::TSql)
    );
    assert_eq!(EngineId::Elasticsearch.paradigm(), Paradigm::Document);
    assert_eq!(EngineId::DynamoDb.paradigm(), Paradigm::Document);
    assert_eq!(EngineId::CouchDb.paradigm(), Paradigm::Document);
    assert_eq!(EngineId::Memcached.paradigm(), Paradigm::KeyValue);
    assert_eq!(EngineId::Memcached.default_dialect(), None);

    let stub = StubDriver;
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    assert_eq!(
        stub.get_table_info(&ctx, None, "orders")
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
}

#[tokio::test]
async fn round5_redactor_new_keys_memcached_stats_and_sqlite_attach_policy() {
    // P0 #3: secretAccessKey, serviceAccountJson, Cookie, Set-Cookie, Proxy-Authorization, X-Amz-Signature
    for key in [
        "secretAccessKey",
        "serviceAccountJson",
        "credentials",
        "Cookie",
        "Set-Cookie",
        "Proxy-Authorization",
        "X-Amz-Signature",
        "customAccessKey",
        "cloudCredentials",
    ] {
        assert!(
            Redactor::is_secret_key(key),
            "expected Redactor::is_secret_key({key:?}) == true"
        );
    }

    let raw = r#"{"secretAccessKey":"aws_sec_99","Cookie":"AuthSession=couch_tok_88"}"#;
    let redacted = Redactor::redact(raw);
    assert!(!redacted.contains("aws_sec_99"), "{redacted}");
    assert!(!redacted.contains("couch_tok_88"), "{redacted}");

    // P1 #7: Memcached STATS subcommand allowlist
    let policy = DefaultSafetyPolicy::new();
    let pid = Uuid::new_v4();
    let prod_ro = ExecutionContext::new(pid, EnvironmentTag::Production, true);
    let prod_rw = ExecutionContext::new(pid, EnvironmentTag::Production, false);
    let dev_rw = ExecutionContext::new(pid, EnvironmentTag::Development, false);

    for safe_stats in [
        vec!["STATS"],
        vec!["STATS", "items"],
        vec!["STATS", "slabs"],
        vec!["STATS", "settings"],
        vec!["STATS", "sizes"],
        vec!["STATS", "conns"],
        vec!["STATS", "cachedump", "1", "100"],
    ] {
        let dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Memcached,
                command: safe_stats.iter().map(|s| s.to_string()).collect(),
            })
            .await
            .unwrap();
        assert_eq!(dec, PolicyDecision::Allow, "{safe_stats:?}");
    }

    for mut_stats in [
        vec!["STATS", "RESET"],
        vec!["STATS", "DETAIL", "ON"],
        vec!["STATS", "SIZES_ENABLE"],
    ] {
        let command: Vec<String> = mut_stats.iter().map(|s| s.to_string()).collect();
        let ro_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_ro.clone(),
                engine: EngineId::Memcached,
                command: command.clone(),
            })
            .await
            .unwrap();
        assert!(
            matches!(ro_dec, PolicyDecision::Deny { .. }),
            "{mut_stats:?}"
        );

        let prod_dec = policy
            .evaluate(&ExecutionIntent::KeyValueCommand {
                context: prod_rw.clone(),
                engine: EngineId::Memcached,
                command,
            })
            .await
            .unwrap();
        assert!(
            matches!(prod_dec, PolicyDecision::RequireConfirmation { .. }),
            "{mut_stats:?}"
        );
    }

    // P0 #1: ATTACH DATABASE and VACUUM INTO blocked in RO and require confirmation in Dev RW
    for dangerous_sqlite in [
        "ATTACH DATABASE '/tmp/cairn.sqlite' AS s",
        "VACUUM INTO '/tmp/pwn.db'",
    ] {
        let stmts = split_statements(dangerous_sqlite, SqlDialect::Sqlite);
        let ro_dec = policy
            .evaluate(&ExecutionIntent::RelationalSql {
                context: prod_ro.clone(),
                engine: EngineId::Sqlite,
                sql: dangerous_sqlite.to_string(),
                statements: stmts.clone(),
            })
            .await
            .unwrap();
        assert!(matches!(ro_dec, PolicyDecision::Deny { .. }));

        let dev_dec = policy
            .evaluate(&ExecutionIntent::RelationalSql {
                context: dev_rw.clone(),
                engine: EngineId::Sqlite,
                sql: dangerous_sqlite.to_string(),
                statements: stmts,
            })
            .await
            .unwrap();
        assert!(matches!(
            dev_dec,
            PolicyDecision::RequireConfirmation { .. }
        ));
    }
}
