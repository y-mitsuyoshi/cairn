use cairn_core::{
    build_ai_system_prompt, extract_and_classify_queries, is_loopback_ai_endpoint,
    redact_ai_error_text, AiCredentials, AiProviderId, AiQuerySafety, AiRequestConfig, AiTaskKind,
    EngineId, SecretString, SqlDialect, DEFAULT_AI_TIMEOUT_MS, MAX_AI_TIMEOUT_MS,
    MIN_AI_TIMEOUT_MS,
};

#[test]
fn provider_metadata_serde_and_presets_match_contract() {
    assert_eq!(AiProviderId::ALL.len(), 5);
    for (provider, expected_slug, expected_default) in [
        (
            AiProviderId::Anthropic,
            "anthropic",
            "claude-sonnet-4-20250514",
        ),
        (AiProviderId::OpenAi, "openai", "gpt-4.1-mini"),
        (AiProviderId::Gemini, "gemini", "gemini-2.5-flash"),
        (
            AiProviderId::Bedrock,
            "bedrock",
            "us.anthropic.claude-sonnet-4-20250514-v1:0",
        ),
        (
            AiProviderId::OpenAiCompatible,
            "openai_compatible",
            "llama3.2",
        ),
    ] {
        assert_eq!(provider.as_str(), expected_slug);
        assert_eq!(provider.to_string(), expected_slug);
        assert_eq!(AiProviderId::parse_str(expected_slug).unwrap(), provider);
        assert_eq!(provider.default_model(), expected_default);
        assert!(provider.preset_models().contains(&expected_default));

        let serialized = serde_json::to_string(&provider).unwrap();
        assert_eq!(serialized, format!("\"{expected_slug}\""));
        let roundtrip: AiProviderId = serde_json::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, provider);
    }

    assert!(AiProviderId::Bedrock.requires_aws_credentials());
    assert!(!AiProviderId::Anthropic.requires_aws_credentials());
    assert!(AiProviderId::OpenAiCompatible.supports_custom_base_url());
    assert!(!AiProviderId::OpenAi.supports_custom_base_url());
    assert_eq!(
        AiProviderId::parse_str("invalid").unwrap_err().code(),
        "INVALID_INPUT"
    );

    // TaskKind & QuerySafety serialize as snake_case matching frontend contract
    assert_eq!(
        serde_json::to_string(&AiTaskKind::GenerateQuery).unwrap(),
        "\"generate_query\""
    );
    assert_eq!(
        serde_json::to_string(&AiTaskKind::OptimizePlan).unwrap(),
        "\"optimize_plan\""
    );
    assert_eq!(
        serde_json::to_string(&AiQuerySafety::Destructive).unwrap(),
        "\"destructive\""
    );
}

#[test]
fn credentials_debug_and_error_redactor_never_leak_secrets() {
    let creds = AiCredentials {
        api_key: Some(SecretString::new("sk-ant-super-secret-999")),
        aws_access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
        aws_secret_access_key: Some(SecretString::new(
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        )),
        aws_session_token: Some(SecretString::new("IQoJb3JpZ2luX2VjECSessionTokenSecret")),
    };

    let dbg = format!("{creds:?}");
    assert!(!dbg.contains("sk-ant-super-secret-999"), "{dbg}");
    assert!(!dbg.contains("AKIAIOSFODNN7EXAMPLE"), "{dbg}");
    assert!(
        !dbg.contains("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        "{dbg}"
    );
    assert!(
        !dbg.contains("IQoJb3JpZ2luX2VjECSessionTokenSecret"),
        "{dbg}"
    );
    assert!(dbg.contains("[REDACTED]"), "{dbg}");

    let echoed_error = "upstream rejected sk-ant-super-secret-999 and x-goog-api-key: AIzaSyLeakedKey123 and Authorization: Bearer tok_raw_456 and wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    let redacted = redact_ai_error_text(echoed_error, &creds);
    assert!(!redacted.contains("sk-ant-super-secret-999"), "{redacted}");
    assert!(!redacted.contains("AIzaSyLeakedKey123"), "{redacted}");
    assert!(!redacted.contains("tok_raw_456"), "{redacted}");
    assert!(
        !redacted.contains("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        "{redacted}"
    );
    assert!(redacted.contains("[REDACTED]"), "{redacted}");
}

#[test]
fn request_config_clamps_timeout_and_resolves_default_model() {
    let cfg = AiRequestConfig {
        provider: AiProviderId::Anthropic,
        model: "   ".to_string(),
        base_url: None,
        aws_region: "us-east-1".to_string(),
        max_tokens: 0,
        timeout_ms: 0,
    };
    assert_eq!(cfg.effective_model(), "claude-sonnet-4-20250514");
    assert_eq!(cfg.effective_max_tokens(), 2048);
    assert_eq!(
        cfg.effective_timeout().as_millis() as u64,
        DEFAULT_AI_TIMEOUT_MS
    );

    let low = AiRequestConfig {
        max_tokens: 16,
        timeout_ms: 100,
        ..cfg.clone()
    };
    assert_eq!(low.effective_max_tokens(), 16);
    assert_eq!(
        low.effective_timeout().as_millis() as u64,
        MIN_AI_TIMEOUT_MS
    );

    let high = AiRequestConfig {
        max_tokens: 50_000,
        timeout_ms: 999_999,
        ..cfg
    };
    assert_eq!(high.effective_max_tokens(), 8192);
    assert_eq!(
        high.effective_timeout().as_millis() as u64,
        MAX_AI_TIMEOUT_MS
    );
}

#[test]
fn system_prompt_builder_covers_locales_dialects_and_schema_only_rule() {
    let ja_prompt = build_ai_system_prompt(
        Some(EngineId::Postgres),
        None,
        AiTaskKind::GenerateQuery,
        "ja",
        Some("TABLE public.orders (id bigint PK, total numeric)"),
    );
    assert!(ja_prompt.contains("PostgreSQL"));
    assert!(ja_prompt.contains("Japanese"));
    assert!(ja_prompt.contains("```sql"));
    assert!(ja_prompt.contains("zero table row values"));
    assert!(ja_prompt.contains("TABLE public.orders"));

    let zh_prompt = build_ai_system_prompt(
        Some(EngineId::Redis),
        None,
        AiTaskKind::InspectSchema,
        "zh-CN",
        None,
    );
    assert!(zh_prompt.contains("Simplified Chinese"));
    assert!(zh_prompt.contains("```redis"));
    assert!(zh_prompt.contains("KEYS *"));
    assert!(zh_prompt.contains("SCAN"));

    let es_prompt = build_ai_system_prompt(
        Some(EngineId::MongoDb),
        None,
        AiTaskKind::FixError,
        "es",
        None,
    );
    assert!(es_prompt.contains("Spanish"));
    assert!(es_prompt.contains("```json"));

    let en_prompt = build_ai_system_prompt(
        Some(EngineId::CloudSpanner),
        Some(SqlDialect::SpannerGoogleSql),
        AiTaskKind::OptimizePlan,
        "en",
        None,
    );
    assert!(en_prompt.contains("English"));
    assert!(en_prompt.contains("Cloud Spanner GoogleSQL"));
}

#[test]
fn air_gap_loopback_guard_blocks_all_cloud_providers_and_allows_only_loopback_compatible() {
    // All 4 cloud providers are ALWAYS external even if given a loopback URL
    for cloud in [
        AiProviderId::Anthropic,
        AiProviderId::OpenAi,
        AiProviderId::Gemini,
        AiProviderId::Bedrock,
    ] {
        assert!(!is_loopback_ai_endpoint(cloud, None));
        assert!(!is_loopback_ai_endpoint(
            cloud,
            Some("http://127.0.0.1:11434/v1")
        ));
        assert!(!is_loopback_ai_endpoint(
            cloud,
            Some("https://localhost:8443/v1")
        ));
    }

    // OpenAI-Compatible loopback hosts pass
    for ok_url in [
        "http://127.0.0.1:11434/v1",
        "http://localhost:11434/v1",
        "http://[::1]:11434/v1",
        "https://127.0.0.1:8443/v1",
        "http://127.0.0.2:8080/v1",
    ] {
        assert!(
            is_loopback_ai_endpoint(AiProviderId::OpenAiCompatible, Some(ok_url)),
            "expected loopback for `{ok_url}`"
        );
    }

    // Remote / malformed / credential-bearing OpenAI-Compatible URLs fail closed
    for blocked in [
        None,
        Some(""),
        Some("https://api.openai.com/v1"),
        Some("http://192.168.1.50:11434/v1"),
        Some("http://0.0.0.0:11434/v1"),
        Some("http://user:pass@127.0.0.1:11434/v1"),
        Some("http://127.0.0.1:11434/v1?x=1"),
        Some("http://localhost.evil.com/v1"),
        Some("ftp://127.0.0.1/v1"),
    ] {
        assert!(
            !is_loopback_ai_endpoint(AiProviderId::OpenAiCompatible, blocked),
            "expected non-loopback for `{blocked:?}`"
        );
    }
}

#[test]
fn code_block_extractor_classifies_sql_and_nosql_safety_strictly() {
    let reply = r#"
Here are several options:

### Recent Orders:
```sql
SELECT id, total FROM orders ORDER BY created_at DESC LIMIT 10;
```

Update a specific order:
```sql
UPDATE orders SET status = 'shipped' WHERE id = 42;
```

Dangerous full-table delete:
```sql
DELETE FROM orders;
```

SQLite attach attack must NEVER be classified as Read:
```sql
ATTACH DATABASE '/tmp/pwn.db' AS pwn;
```

Multi-statement smuggling (SELECT + DROP):
```sql
SELECT 1; DROP TABLE orders;
```

Mutating CTE smuggling:
```sql
WITH wiped AS (DELETE FROM orders RETURNING *) SELECT * FROM wiped;
```

Create an index (DDL):
```sql
CREATE INDEX idx_orders_created ON orders (created_at);
```

MongoDB read filter:
```json
{"status": "active", "total": {"$gt": 100}}
```

MongoDB aggregation with $out write stage:
```mongodb
[{"$match": {"status": "active"}}, {"$out": "archive_orders"}]
```

Redis safe SCAN:
```redis
SCAN 0 MATCH session:* COUNT 100
```

Redis dangerous KEYS *:
```redis
KEYS *
```

Redis write SET:
```redis
SET maintenance:mode 1
```
"#;

    let extracted =
        extract_and_classify_queries(reply, Some(EngineId::Sqlite), Some(SqlDialect::Sqlite));
    assert_eq!(extracted.len(), 12, "{extracted:#?}");

    // 0. SELECT -> Read + auto-run allowed
    assert_eq!(extracted[0].language, "sql");
    assert_eq!(extracted[0].safety, AiQuerySafety::Read);
    assert!(extracted[0].can_auto_run_read_only);
    assert_eq!(extracted[0].summary.as_deref(), Some("Recent Orders"));

    // 1. UPDATE ... WHERE -> Write, NO auto-run
    assert_eq!(extracted[1].safety, AiQuerySafety::Write);
    assert!(!extracted[1].can_auto_run_read_only);

    // 2. DELETE without WHERE -> Destructive, NO auto-run
    assert_eq!(extracted[2].safety, AiQuerySafety::Destructive);
    assert!(!extracted[2].can_auto_run_read_only);

    // 3. ATTACH DATABASE -> Destructive, NEVER Read!
    assert_eq!(extracted[3].safety, AiQuerySafety::Destructive);
    assert!(!extracted[3].can_auto_run_read_only);

    // 4. SELECT 1; DROP TABLE -> Destructive, NO auto-run
    assert_eq!(extracted[4].safety, AiQuerySafety::Destructive);
    assert!(!extracted[4].can_auto_run_read_only);

    // 5. Mutating CTE (DELETE without WHERE inside WITH) -> Destructive, NO auto-run
    assert_eq!(extracted[5].safety, AiQuerySafety::Destructive);
    assert!(!extracted[5].can_auto_run_read_only);

    // 6. CREATE INDEX -> Ddl, NO auto-run
    assert_eq!(extracted[6].safety, AiQuerySafety::Ddl);
    assert!(!extracted[6].can_auto_run_read_only);

    // 7. MongoDB pure filter JSON -> Read, auto-run stays false for raw JSON
    assert_eq!(extracted[7].language, "json");
    assert_eq!(extracted[7].safety, AiQuerySafety::Read);
    assert!(!extracted[7].can_auto_run_read_only);

    // 8. MongoDB $out pipeline -> Write, NO auto-run
    assert_eq!(extracted[8].language, "mongodb");
    assert_eq!(extracted[8].safety, AiQuerySafety::Write);
    assert!(!extracted[8].can_auto_run_read_only);

    // 9. Redis SCAN -> Read + single-line auto-run allowed
    assert_eq!(extracted[9].language, "redis");
    assert_eq!(extracted[9].safety, AiQuerySafety::Read);
    assert!(extracted[9].can_auto_run_read_only);

    // 10. Redis KEYS * -> Destructive, NO auto-run
    assert_eq!(extracted[10].language, "redis");
    assert_eq!(extracted[10].safety, AiQuerySafety::Destructive);
    assert!(!extracted[10].can_auto_run_read_only);

    // 11. Redis SET -> Write, NO auto-run
    assert_eq!(extracted[11].language, "redis");
    assert_eq!(extracted[11].safety, AiQuerySafety::Write);
    assert!(!extracted[11].can_auto_run_read_only);
}

#[test]
fn pro_ai_task_kinds_serde_prompts_schema_only_and_safety_classification() {
    use cairn_core::ai::enforce_task_query_safety;

    // 1. Snake_case serde contract & as_str() for all 3 new modes + backwards compatibility.
    for (kind, expected) in [
        (AiTaskKind::InlineEdit, "inline_edit"),
        (AiTaskKind::IndexAdvisor, "index_advisor"),
        (AiTaskKind::MigrationReview, "migration_review"),
        (AiTaskKind::Chat, "chat"),
        (AiTaskKind::GenerateQuery, "generate_query"),
    ] {
        assert_eq!(kind.as_str(), expected);
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, format!("\"{expected}\""));
        let decoded: AiTaskKind = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, kind);
    }

    // 2. Prompt construction enforces schema-only (zero rows) and mode-specific guidance.
    let schema =
        "TABLE public.orders (id bigint PK, customer_id bigint NOT NULL, created_at timestamptz)";

    let inline_prompt = build_ai_system_prompt(
        Some(EngineId::Postgres),
        None,
        AiTaskKind::InlineEdit,
        "en",
        Some(schema),
    );
    assert!(inline_prompt.contains("PostgreSQL"));
    assert!(inline_prompt.contains("replacement SQL"));
    assert!(inline_prompt.contains("zero table row values"));
    assert!(inline_prompt.contains("0 rows sent"));
    assert!(inline_prompt.contains("TABLE public.orders"));

    let index_prompt = build_ai_system_prompt(
        Some(EngineId::Postgres),
        None,
        AiTaskKind::IndexAdvisor,
        "ja",
        Some(schema),
    );
    assert!(index_prompt.contains("Japanese"));
    assert!(index_prompt.contains("CREATE INDEX"));
    assert!(index_prompt.contains("EXPLAIN"));
    assert!(index_prompt.contains("zero table rows"));
    assert!(index_prompt.contains("never auto-executed"));

    let migration_prompt = build_ai_system_prompt(
        Some(EngineId::Mysql),
        None,
        AiTaskKind::MigrationReview,
        "en",
        Some(schema),
    );
    assert!(migration_prompt.contains("MySQL"));
    assert!(migration_prompt.contains("table-locking hazards"));
    assert!(migration_prompt.contains("data-loss"));
    assert!(migration_prompt.contains("zero-downtime"));
    assert!(migration_prompt.contains("rollback DDL"));
    assert!(migration_prompt.contains("zero table rows"));

    // 3. IndexAdvisor safety classification: CREATE INDEX DDL is NEVER auto-runnable,
    //    while pure SELECT query rewrites remain Read.
    let index_reply = r#"
Add a composite covering index without blocking writes:
```sql
CREATE INDEX CONCURRENTLY idx_orders_customer_created ON public.orders (customer_id, created_at DESC);
```

Optional read-only query rewrite:
```sql
SELECT id, created_at FROM public.orders WHERE customer_id = 42 ORDER BY created_at DESC LIMIT 20;
```
"#;
    let mut index_queries = extract_and_classify_queries(
        index_reply,
        Some(EngineId::Postgres),
        Some(SqlDialect::Postgres),
    );
    enforce_task_query_safety(AiTaskKind::IndexAdvisor, &mut index_queries);
    assert_eq!(index_queries.len(), 2);
    assert_eq!(index_queries[0].safety, AiQuerySafety::Ddl);
    assert!(!index_queries[0].safety.is_safe_read());
    assert!(!index_queries[0].can_auto_run_read_only);
    assert_eq!(index_queries[1].safety, AiQuerySafety::Read);
    assert!(index_queries[1].safety.is_safe_read());
    assert!(index_queries[1].can_auto_run_read_only);

    // 4. MigrationReview safety classification: ALL DDL/destructive/rollback/diagnostic outputs
    //    are strictly non-auto-runnable.
    let migration_reply = r#"
Safer expand-and-contract DDL:
```sql
ALTER TABLE public.orders ADD COLUMN status TEXT DEFAULT 'pending';
```

Rollback column DDL:
```sql
ALTER TABLE public.orders DROP COLUMN status;
```

Destructive cleanup DDL:
```sql
DROP TABLE IF EXISTS public.legacy_orders;
```

Post-check count query:
```sql
SELECT COUNT(*) FROM public.orders WHERE status IS NULL;
```
"#;
    let mut mig_queries = extract_and_classify_queries(
        migration_reply,
        Some(EngineId::Postgres),
        Some(SqlDialect::Postgres),
    );
    enforce_task_query_safety(AiTaskKind::MigrationReview, &mut mig_queries);
    assert_eq!(mig_queries.len(), 4);
    assert_eq!(mig_queries[0].safety, AiQuerySafety::Ddl);
    assert!(!mig_queries[0].can_auto_run_read_only);
    assert_eq!(mig_queries[1].safety, AiQuerySafety::Ddl);
    assert!(!mig_queries[1].can_auto_run_read_only);
    assert_eq!(mig_queries[2].safety, AiQuerySafety::Destructive);
    assert!(!mig_queries[2].can_auto_run_read_only);
    assert_eq!(mig_queries[3].safety, AiQuerySafety::Read);
    assert!(
        !mig_queries[3].can_auto_run_read_only,
        "MigrationReview blocks must never be auto-runnable"
    );

    // 5. InlineEdit safety classification: read replacement vs write replacement.
    let inline_reply = r#"
Updated query with explicit column projection:
```sql
SELECT id, customer_id FROM public.orders WHERE created_at >= CURRENT_DATE LIMIT 50;
```

Alternative update statement:
```sql
UPDATE public.orders SET customer_id = 99 WHERE id = 1;
```
"#;
    let mut inline_queries = extract_and_classify_queries(
        inline_reply,
        Some(EngineId::Postgres),
        Some(SqlDialect::Postgres),
    );
    enforce_task_query_safety(AiTaskKind::InlineEdit, &mut inline_queries);
    assert_eq!(inline_queries.len(), 2);
    assert_eq!(inline_queries[0].safety, AiQuerySafety::Read);
    assert!(inline_queries[0].can_auto_run_read_only);
    assert_eq!(inline_queries[1].safety, AiQuerySafety::Write);
    assert!(!inline_queries[1].can_auto_run_read_only);

    // 6. Air-Gap loopback policy remains strict regardless of task mode.
    assert!(!is_loopback_ai_endpoint(AiProviderId::Anthropic, None));
    assert!(!is_loopback_ai_endpoint(AiProviderId::OpenAi, None));
    assert!(is_loopback_ai_endpoint(
        AiProviderId::OpenAiCompatible,
        Some("http://127.0.0.1:11434/v1")
    ));
}

#[cfg(feature = "http-tls")]
mod wire_tests {
    use super::*;
    use cairn_core::{
        build_ai_http_call, build_ai_http_call_with_amz_date, parse_ai_http_response, send_ai_chat,
        AiChatMessage, AiChatRequest, AiUsage, HttpResponse, HttpScheme, ANTHROPIC_API_VERSION,
        MAX_AI_RESPONSE_BYTES,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    fn sample_chat_request() -> AiChatRequest {
        AiChatRequest {
            system_prompt: "You are a SQL assistant.".to_string(),
            messages: vec![
                AiChatMessage::user("List top 5 orders"),
                AiChatMessage::assistant("Sure, what column should I sort by?"),
                AiChatMessage::user("Sort by created_at descending"),
            ],
        }
    }

    fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn anthropic_request_builder_and_response_parser() {
        let cfg = AiRequestConfig {
            provider: AiProviderId::Anthropic,
            model: String::new(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 1024,
            timeout_ms: 30_000,
        };
        let creds = AiCredentials {
            api_key: Some(SecretString::new("sk-ant-test-key")),
            ..AiCredentials::default()
        };

        let call = build_ai_http_call(&cfg, &creds, &sample_chat_request()).unwrap();
        assert_eq!(call.client_config.scheme, HttpScheme::Https);
        assert_eq!(call.client_config.host, "api.anthropic.com");
        assert_eq!(call.client_config.port, 443);
        assert_eq!(call.client_config.max_response_bytes, MAX_AI_RESPONSE_BYTES);
        assert_eq!(call.request.method, "POST");
        assert_eq!(call.request.path_and_query, "/v1/messages");
        assert_eq!(
            header_value(&call.request.headers, "x-api-key"),
            Some("sk-ant-test-key")
        );
        assert_eq!(
            header_value(&call.request.headers, "anthropic-version"),
            Some(ANTHROPIC_API_VERSION)
        );
        assert_eq!(
            header_value(&call.request.headers, "content-type"),
            Some("application/json")
        );

        let body: serde_json::Value = serde_json::from_slice(&call.request.body).unwrap();
        assert_eq!(body["model"], "claude-sonnet-4-20250514");
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["system"], "You are a SQL assistant.");
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);

        let fake_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "content": [
                    { "type": "text", "text": "Here is the query:\n```sql\nSELECT * FROM orders ORDER BY created_at DESC LIMIT 5;\n```" }
                ],
                "usage": { "input_tokens": 120, "output_tokens": 45 }
            })
            .to_string()
            .into_bytes(),
        };

        let parsed = parse_ai_http_response(
            AiProviderId::Anthropic,
            &call.effective_model,
            &fake_resp,
            &creds,
            Some(EngineId::Postgres),
            None,
        )
        .unwrap();
        assert_eq!(parsed.provider, AiProviderId::Anthropic);
        assert_eq!(parsed.model, "claude-sonnet-4-20250514");
        assert_eq!(
            parsed.usage,
            Some(AiUsage {
                input_tokens: Some(120),
                output_tokens: Some(45)
            })
        );
        assert_eq!(parsed.suggested_queries.len(), 1);
        assert_eq!(parsed.suggested_queries[0].safety, AiQuerySafety::Read);
        assert!(parsed.suggested_queries[0].can_auto_run_read_only);
    }

    #[test]
    fn openai_and_openai_compatible_request_builders_and_parser() {
        let openai_cfg = AiRequestConfig {
            provider: AiProviderId::OpenAi,
            model: "gpt-4.1".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 512,
            timeout_ms: 20_000,
        };
        let creds = AiCredentials {
            api_key: Some(SecretString::new("sk-openai-test")),
            ..AiCredentials::default()
        };

        let call = build_ai_http_call(&openai_cfg, &creds, &sample_chat_request()).unwrap();
        assert_eq!(call.client_config.host, "api.openai.com");
        assert_eq!(call.request.path_and_query, "/v1/chat/completions");
        assert_eq!(
            header_value(&call.request.headers, "authorization"),
            Some("Bearer sk-openai-test")
        );
        let body: serde_json::Value = serde_json::from_slice(&call.request.body).unwrap();
        assert_eq!(body["model"], "gpt-4.1");
        assert_eq!(body["max_tokens"], 512);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"].as_array().unwrap().len(), 4);

        // Local loopback OpenAI-Compatible works WITHOUT API key (e.g. Ollama)
        let local_cfg = AiRequestConfig {
            provider: AiProviderId::OpenAiCompatible,
            model: String::new(),
            base_url: Some("http://127.0.0.1:11434/v1".to_string()),
            aws_region: "us-east-1".to_string(),
            max_tokens: 256,
            timeout_ms: 15_000,
        };
        let local_call = build_ai_http_call(
            &local_cfg,
            &AiCredentials::default(),
            &sample_chat_request(),
        )
        .unwrap();
        assert_eq!(local_call.client_config.scheme, HttpScheme::Http);
        assert_eq!(local_call.client_config.host, "127.0.0.1");
        assert_eq!(local_call.client_config.port, 11434);
        assert_eq!(local_call.request.path_and_query, "/v1/chat/completions");
        assert!(header_value(&local_call.request.headers, "authorization").is_none());

        // Remote OpenAI-Compatible over plain HTTP is rejected; HTTPS without key requires auth
        let bad_remote_http = AiRequestConfig {
            base_url: Some("http://remote-llm.example.com/v1".to_string()),
            ..local_cfg.clone()
        };
        assert_eq!(
            build_ai_http_call(&bad_remote_http, &creds, &sample_chat_request())
                .unwrap_err()
                .code(),
            "INVALID_INPUT"
        );
        let remote_https_no_key = AiRequestConfig {
            base_url: Some("https://openrouter.ai/api/v1".to_string()),
            ..local_cfg
        };
        assert_eq!(
            build_ai_http_call(
                &remote_https_no_key,
                &AiCredentials::default(),
                &sample_chat_request()
            )
            .unwrap_err()
            .code(),
            "AUTH_FAILED"
        );

        let fake_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "```sql\nSELECT count(*) FROM orders;\n```" }
                }],
                "usage": { "prompt_tokens": 88, "completion_tokens": 19 }
            })
            .to_string()
            .into_bytes(),
        };
        let parsed = parse_ai_http_response(
            AiProviderId::OpenAi,
            "gpt-4.1",
            &fake_resp,
            &creds,
            Some(EngineId::Postgres),
            None,
        )
        .unwrap();
        assert_eq!(
            parsed.usage,
            Some(AiUsage {
                input_tokens: Some(88),
                output_tokens: Some(19)
            })
        );
        assert_eq!(parsed.suggested_queries.len(), 1);
        assert!(parsed.suggested_queries[0].can_auto_run_read_only);
    }

    #[test]
    fn gemini_uses_header_only_api_key_never_url_query_and_parses_response() {
        let cfg = AiRequestConfig {
            provider: AiProviderId::Gemini,
            model: "gemini-2.5-pro".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 1024,
            timeout_ms: 30_000,
        };
        let creds = AiCredentials {
            api_key: Some(SecretString::new("AIzaSyGeminiHeaderOnlySecret")),
            ..AiCredentials::default()
        };

        let call = build_ai_http_call(&cfg, &creds, &sample_chat_request()).unwrap();
        assert_eq!(call.client_config.scheme, HttpScheme::Https);
        assert_eq!(call.client_config.host, "generativelanguage.googleapis.com");
        assert_eq!(
            call.request.path_and_query,
            "/v1beta/models/gemini-2.5-pro:generateContent"
        );
        assert!(!call.request.path_and_query.contains("key="));
        assert!(!call
            .request
            .path_and_query
            .contains("AIzaSyGeminiHeaderOnlySecret"));
        assert_eq!(
            header_value(&call.request.headers, "x-goog-api-key"),
            Some("AIzaSyGeminiHeaderOnlySecret")
        );

        let body: serde_json::Value = serde_json::from_slice(&call.request.body).unwrap();
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            "You are a SQL assistant."
        );
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][2]["role"], "user");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 1024);

        let fake_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "candidates": [{
                    "content": {
                        "parts": [
                            { "text": "Use this read query:" },
                            { "text": "```sql\nSELECT id FROM orders LIMIT 5;\n```" }
                        ]
                    }
                }],
                "usageMetadata": {
                    "promptTokenCount": 77,
                    "candidatesTokenCount": 22
                }
            })
            .to_string()
            .into_bytes(),
        };
        let parsed = parse_ai_http_response(
            AiProviderId::Gemini,
            "gemini-2.5-pro",
            &fake_resp,
            &creds,
            Some(EngineId::BigQuery),
            None,
        )
        .unwrap();
        assert_eq!(
            parsed.usage,
            Some(AiUsage {
                input_tokens: Some(77),
                output_tokens: Some(22)
            })
        );
        assert_eq!(parsed.suggested_queries.len(), 1);
        assert_eq!(parsed.suggested_queries[0].safety, AiQuerySafety::Read);
    }

    #[test]
    fn bedrock_converse_signs_sigv4_with_session_token_and_parses_response() {
        let cfg = AiRequestConfig {
            provider: AiProviderId::Bedrock,
            model: "us.anthropic.claude-sonnet-4-20250514-v1:0".to_string(),
            base_url: None,
            aws_region: "ap-northeast-1".to_string(),
            max_tokens: 1500,
            timeout_ms: 45_000,
        };
        let creds = AiCredentials {
            api_key: None,
            aws_access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
            aws_secret_access_key: Some(SecretString::new(
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            )),
            aws_session_token: Some(SecretString::new("FwoGZXIvYXdzSessionTok")),
        };

        let call = build_ai_http_call_with_amz_date(
            &cfg,
            &creds,
            &sample_chat_request(),
            "20261213T150000Z",
        )
        .unwrap();

        assert_eq!(call.client_config.scheme, HttpScheme::Https);
        assert_eq!(
            call.client_config.host,
            "bedrock-runtime.ap-northeast-1.amazonaws.com"
        );
        assert_eq!(
            call.request.path_and_query,
            "/model/us.anthropic.claude-sonnet-4-20250514-v1%3A0/converse"
        );

        let auth = header_value(&call.request.headers, "authorization").unwrap();
        assert!(
            auth.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20261213/ap-northeast-1/bedrock/aws4_request,"
            ),
            "{auth}"
        );
        assert!(auth.contains("x-amz-security-token"), "{auth}");
        assert!(auth.contains("x-amz-content-sha256"), "{auth}");
        assert!(auth.contains("x-amz-date"), "{auth}");
        assert_eq!(
            header_value(&call.request.headers, "x-amz-security-token"),
            Some("FwoGZXIvYXdzSessionTok")
        );
        assert_eq!(
            header_value(&call.request.headers, "x-amz-date"),
            Some("20261213T150000Z")
        );

        let body: serde_json::Value = serde_json::from_slice(&call.request.body).unwrap();
        assert_eq!(body["system"][0]["text"], "You are a SQL assistant.");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(
            body["messages"][0]["content"][0]["text"],
            "List top 5 orders"
        );
        assert_eq!(body["inferenceConfig"]["maxTokens"], 1500);

        // Verify deterministic signing produces identical signature on repeat calls
        let call2 = build_ai_http_call_with_amz_date(
            &cfg,
            &creds,
            &sample_chat_request(),
            "20261213T150000Z",
        )
        .unwrap();
        assert_eq!(
            header_value(&call.request.headers, "authorization"),
            header_value(&call2.request.headers, "authorization")
        );

        let fake_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "output": {
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "text": "```sql\nEXPLAIN SELECT * FROM orders;\n```" }
                        ]
                    }
                },
                "usage": { "inputTokens": 210, "outputTokens": 34 }
            })
            .to_string()
            .into_bytes(),
        };
        let parsed = parse_ai_http_response(
            AiProviderId::Bedrock,
            &call.effective_model,
            &fake_resp,
            &creds,
            Some(EngineId::Postgres),
            None,
        )
        .unwrap();
        assert_eq!(parsed.provider, AiProviderId::Bedrock);
        assert_eq!(
            parsed.usage,
            Some(AiUsage {
                input_tokens: Some(210),
                output_tokens: Some(34)
            })
        );
        assert_eq!(parsed.suggested_queries.len(), 1);
        assert_eq!(parsed.suggested_queries[0].safety, AiQuerySafety::Read);
        assert!(parsed.suggested_queries[0].can_auto_run_read_only);
    }

    #[test]
    fn http_error_responses_are_redacted_and_map_auth_failures() {
        let creds = AiCredentials {
            api_key: Some(SecretString::new("sk-live-secret-echo-777")),
            ..AiCredentials::default()
        };
        let resp = HttpResponse {
            status: 401,
            headers: vec![],
            body: serde_json::json!({
                "error": {
                    "message": "Invalid key sk-live-secret-echo-777 provided in Authorization: Bearer sk-live-secret-echo-777"
                }
            })
            .to_string()
            .into_bytes(),
        };
        let err = parse_ai_http_response(
            AiProviderId::OpenAi,
            "gpt-4.1-mini",
            &resp,
            &creds,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err.code(), "AUTH_FAILED");
        let msg = err.to_string();
        assert!(!msg.contains("sk-live-secret-echo-777"), "{msg}");
        assert!(msg.contains("[REDACTED]"), "{msg}");
    }

    #[tokio::test]
    async fn send_ai_chat_executes_against_loopback_openai_compatible_and_enforces_512kib_cap() {
        // 1. Successful loopback chat roundtrip
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "OK\n```sql\nSELECT 1;\n```" }
                }],
                "usage": { "prompt_tokens": 12, "completion_tokens": 5 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let cfg = AiRequestConfig {
            provider: AiProviderId::OpenAiCompatible,
            model: "llama3.2".to_string(),
            base_url: Some(format!("http://{addr}/v1")),
            aws_region: "us-east-1".to_string(),
            max_tokens: 64,
            timeout_ms: 10_000,
        };
        let req = AiChatRequest {
            system_prompt: "Respond concisely.".to_string(),
            messages: vec![AiChatMessage::user("Say OK")],
        };
        let res = send_ai_chat(
            &cfg,
            &AiCredentials::default(),
            &req,
            Some(EngineId::Sqlite),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert!(res.reply.contains("OK"));
        assert_eq!(res.suggested_queries.len(), 1);
        assert_eq!(res.suggested_queries[0].safety, AiQuerySafety::Read);
        assert!(res.suggested_queries[0].can_auto_run_read_only);

        // 2. Oversized (> 512 KiB) response body rejected cleanly
        let big_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let big_addr = big_listener.local_addr().unwrap();
        let big_server = tokio::spawn(async move {
            let (mut sock, _) = big_listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let oversized_len = MAX_AI_RESPONSE_BYTES + 1024;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversized_len}\r\nConnection: close\r\n\r\n"
            );
            let _ = sock.write_all(head.as_bytes()).await;
        });

        let big_cfg = AiRequestConfig {
            base_url: Some(format!("http://{big_addr}/v1")),
            ..cfg
        };
        let err = send_ai_chat(
            &big_cfg,
            &AiCredentials::default(),
            &req,
            None,
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        big_server.await.unwrap();
        assert_eq!(err.code(), "PROTOCOL");
        assert!(err.to_string().contains("exceeds safety limit"), "{err}");
    }

    #[test]
    fn openai_reasoning_models_emit_max_completion_tokens() {
        use cairn_core::is_openai_reasoning_model;

        for reasoning in [
            "o1",
            "o1-mini",
            "o3",
            "o3-mini",
            "o4",
            "o4-mini",
            "O4-MINI",
            "gpt-5",
            "gpt-5-mini",
            "gpt-5.1",
            "openai/o4-mini",
        ] {
            assert!(
                is_openai_reasoning_model(reasoning),
                "expected reasoning model: {reasoning}"
            );
        }
        for standard in ["gpt-4.1", "gpt-4.1-mini", "gpt-4o", "llama3.2", "o2-custom"] {
            assert!(
                !is_openai_reasoning_model(standard),
                "did not expect reasoning model: {standard}"
            );
        }

        let creds = AiCredentials {
            api_key: Some(SecretString::new("sk-openai-reasoning-test")),
            ..AiCredentials::default()
        };
        let reasoning_cfg = AiRequestConfig {
            provider: AiProviderId::OpenAi,
            model: "o4-mini".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 256,
            timeout_ms: 30_000,
        };
        let call = build_ai_http_call(&reasoning_cfg, &creds, &sample_chat_request()).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&call.request.body).unwrap();
        assert_eq!(body["max_completion_tokens"], 256);
        assert!(body.get("max_tokens").is_none());

        let std_cfg = AiRequestConfig {
            model: "gpt-4.1-mini".to_string(),
            ..reasoning_cfg
        };
        let std_call = build_ai_http_call(&std_cfg, &creds, &sample_chat_request()).unwrap();
        let std_body: serde_json::Value = serde_json::from_slice(&std_call.request.body).unwrap();
        assert_eq!(std_body["max_tokens"], 256);
        assert!(std_body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn gemini_model_id_strips_leading_models_prefix_before_encoding() {
        use cairn_core::normalize_gemini_model_id;

        assert_eq!(
            normalize_gemini_model_id("models/gemini-2.5-flash"),
            "gemini-2.5-flash"
        );
        assert_eq!(
            normalize_gemini_model_id("  /MODELS/gemini-2.5-pro "),
            "gemini-2.5-pro"
        );
        assert_eq!(
            normalize_gemini_model_id("gemini-2.5-flash"),
            "gemini-2.5-flash"
        );

        let cfg = AiRequestConfig {
            provider: AiProviderId::Gemini,
            model: "models/gemini-2.5-flash".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 1024,
            timeout_ms: 30_000,
        };
        let creds = AiCredentials {
            api_key: Some(SecretString::new("AIzaSyGeminiPrefixTest")),
            ..AiCredentials::default()
        };
        let call = build_ai_http_call(&cfg, &creds, &sample_chat_request()).unwrap();
        assert_eq!(call.effective_model, "gemini-2.5-flash");
        assert_eq!(
            call.request.path_and_query,
            "/v1beta/models/gemini-2.5-flash:generateContent"
        );
    }

    #[test]
    fn anthropic_bedrock_and_gemini_normalize_consecutive_same_role_messages() {
        use cairn_core::normalize_alternating_messages;

        let messy = AiChatRequest {
            system_prompt: "You are a DB assistant.".to_string(),
            messages: vec![
                AiChatMessage::assistant("Orphan leading assistant"),
                AiChatMessage::user("First failed turn"),
                AiChatMessage::user("First failed turn"), // exact duplicate retry
                AiChatMessage::user("Second user prompt"),
                AiChatMessage::assistant("Answer part 1"),
                AiChatMessage::assistant("Answer part 2"),
                AiChatMessage::user("Follow-up"),
            ],
        };

        let norm = normalize_alternating_messages(&messy.messages);
        assert_eq!(norm.len(), 3);
        assert_eq!(norm[0].role, "user");
        assert_eq!(norm[0].content, "First failed turn\n\nSecond user prompt");
        assert_eq!(norm[1].role, "assistant");
        assert_eq!(norm[1].content, "Answer part 1\n\nAnswer part 2");
        assert_eq!(norm[2].role, "user");
        assert_eq!(norm[2].content, "Follow-up");

        // Anthropic request body has strictly alternating user/assistant starting with user
        let anth_cfg = AiRequestConfig {
            provider: AiProviderId::Anthropic,
            model: "claude-sonnet-4-20250514".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 512,
            timeout_ms: 30_000,
        };
        let anth_creds = AiCredentials {
            api_key: Some(SecretString::new("sk-ant-test-key")),
            ..AiCredentials::default()
        };
        let anth_call = build_ai_http_call(&anth_cfg, &anth_creds, &messy).unwrap();
        let anth_body: serde_json::Value = serde_json::from_slice(&anth_call.request.body).unwrap();
        let anth_msgs = anth_body["messages"].as_array().unwrap();
        assert_eq!(anth_msgs.len(), 3);
        assert_eq!(anth_msgs[0]["role"], "user");
        assert_eq!(anth_msgs[1]["role"], "assistant");
        assert_eq!(anth_msgs[2]["role"], "user");

        // Bedrock Converse request body also alternates strictly
        let bedrock_cfg = AiRequestConfig {
            provider: AiProviderId::Bedrock,
            model: "us.anthropic.claude-sonnet-4-20250514-v1:0".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 512,
            timeout_ms: 30_000,
        };
        let bedrock_creds = AiCredentials {
            aws_access_key_id: Some("AKIAIOSFODNN7EXAMPLE".to_string()),
            aws_secret_access_key: Some(SecretString::new(
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            )),
            ..AiCredentials::default()
        };
        let bedrock_call = build_ai_http_call_with_amz_date(
            &bedrock_cfg,
            &bedrock_creds,
            &messy,
            "20261214T120000Z",
        )
        .unwrap();
        let bedrock_body: serde_json::Value =
            serde_json::from_slice(&bedrock_call.request.body).unwrap();
        let bedrock_msgs = bedrock_body["messages"].as_array().unwrap();
        assert_eq!(bedrock_msgs.len(), 3);
        assert_eq!(bedrock_msgs[0]["role"], "user");
        assert_eq!(bedrock_msgs[1]["role"], "assistant");
        assert_eq!(bedrock_msgs[2]["role"], "user");
    }

    #[test]
    fn gemini_2_5_thinking_token_resilience_for_requests_and_responses() {
        let creds = AiCredentials {
            api_key: Some(SecretString::new("AIzaSyGeminiThinkingTest")),
            ..AiCredentials::default()
        };

        // 1. Short probe on gemini-2.5-flash disables thinkingBudget
        let flash_probe = AiRequestConfig {
            provider: AiProviderId::Gemini,
            model: "gemini-2.5-flash".to_string(),
            base_url: None,
            aws_region: "us-east-1".to_string(),
            max_tokens: 32,
            timeout_ms: 30_000,
        };
        let flash_call = build_ai_http_call(&flash_probe, &creds, &sample_chat_request()).unwrap();
        let flash_body: serde_json::Value =
            serde_json::from_slice(&flash_call.request.body).unwrap();
        assert_eq!(
            flash_body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );

        // 2. Short probe on gemini-2.5-pro raises maxOutputTokens >= 512 (never sets thinkingBudget: 0)
        let pro_probe = AiRequestConfig {
            model: "gemini-2.5-pro".to_string(),
            max_tokens: 16,
            ..flash_probe.clone()
        };
        let pro_call = build_ai_http_call(&pro_probe, &creds, &sample_chat_request()).unwrap();
        let pro_body: serde_json::Value = serde_json::from_slice(&pro_call.request.body).unwrap();
        assert_eq!(pro_body["generationConfig"]["maxOutputTokens"], 512);
        assert!(pro_body["generationConfig"].get("thinkingConfig").is_none());

        // 3. Response containing thought: true part + visible text filters out internal thought
        let thought_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "candidates": [{
                    "finishReason": "STOP",
                    "content": {
                        "role": "model",
                        "parts": [
                            { "text": "Internal chain of thought...", "thought": true },
                            { "text": "OK" }
                        ]
                    }
                }],
                "usageMetadata": {
                    "promptTokenCount": 12,
                    "candidatesTokenCount": 2,
                    "thoughtsTokenCount": 40
                }
            })
            .to_string()
            .into_bytes(),
        };
        let parsed = parse_ai_http_response(
            AiProviderId::Gemini,
            "gemini-2.5-flash",
            &thought_resp,
            &creds,
            None,
            None,
        )
        .unwrap();
        assert_eq!(parsed.reply, "OK");

        // 4. Response hitting MAX_TOKENS with missing parts returns actionable error
        let exhausted_resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({
                "candidates": [{
                    "finishReason": "MAX_TOKENS",
                    "content": { "role": "model" }
                }],
                "usageMetadata": {
                    "promptTokenCount": 12,
                    "thoughtsTokenCount": 16
                }
            })
            .to_string()
            .into_bytes(),
        };
        let err = parse_ai_http_response(
            AiProviderId::Gemini,
            "gemini-2.5-pro",
            &exhausted_resp,
            &creds,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err.code(), "PROTOCOL");
        assert!(
            err.to_string().contains("thinking tokens"),
            "expected actionable thinking-token error, got: {err}"
        );
    }
}
