#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use base64::Engine;
use cairn_core::{AiQuerySafety, AiTaskKind, CairnError, EnvironmentTag};
use cairn_desktop_lib::ai_commands::{
    ai_assist_impl, save_ai_config_impl, AiAssistRequest, SaveAiConfigRequest,
};
use cairn_desktop_lib::commands::{
    connect_sqlite_impl, disconnect_source_impl, execute_sql_impl, get_app_settings_impl,
    list_active_sessions_ipc_impl, list_db_objects_ipc_impl, set_connection_read_only_impl,
    update_app_settings_impl, ConnectSqliteRequest, DbObjectKind, ExecuteSqlRequest,
    ListActiveSessionsRequest, ListDbObjectsRequest,
};
use cairn_desktop_lib::state::AppState;
use cairn_store::AppSettings;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn spawn_mock_ai_server(
    captured_requests: Arc<Mutex<Vec<String>>>,
    responses: Vec<String>,
) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        for reply in responses {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut content_length: Option<usize> = None;
            let mut header_end: Option<usize> = None;

            loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&req_buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = v.trim().parse::<usize>().ok();
                                }
                            }
                        }
                    }
                }
                if let Some(hend) = header_end {
                    let expected = content_length.unwrap_or(0);
                    if req_buf.len() >= hend + expected {
                        break;
                    }
                }
            }

            let raw_req = String::from_utf8_lossy(&req_buf).to_string();
            captured_requests.lock().unwrap().push(raw_req);

            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": reply
                    }
                }],
                "usage": {
                    "prompt_tokens": 110,
                    "completion_tokens": 48
                }
            })
            .to_string();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(http.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    port
}

/// Minimal valid SQLite 3 database (`PRAGMA page_size = 512`, `PRAGMA integrity_check == ok`)
/// containing tables `items` + `item_audit`, view `active_items_view`, and trigger
/// `trg_items_after_insert`.
const SQLITE_VIEW_AND_TRIGGER_FIXTURE_B64: &str = concat!(
    "U1FMaXRlIGZvcm1hdCAzAAIAAQEAQCAgAAAABAAAAAUAAAAAAAAAAAAAAAQAAAAEAAAAAAAAAAAAAAABAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEAC5jAQUAAAABAfsAAAAABQH7AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABAMNAAAAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA0AAAAAAgAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAADQAAAAMAiQABhgEDAIkAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAHgDBxUvLwiBI3ZpZXdh",
    "Y3RpdmVfaXRlbXNfdmlld2FjdGl2ZV9pdGVtc192aWV3Q1JFQVRFIFZJRVcgYWN0aXZlX2l0ZW1zX3ZpZXcgAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAB4AwcVLy8IgSN2aWV3YWN0aXZlX2l0ZW1zX3ZpZXdhY3RpdmVfaXRlbXNfdmlld0NSRUFU",
    "RSBWSUVXIGFjdGl2ZV9pdGVtc192aWV3IEFTIFNFTEVDVCBpZCwgc2t1IEZST00gaXRlbXMgV0hFUkUgYWN0aXZlID0g",
    "MYEAAgcXISEBgUt0YWJsZWl0ZW1fYXVkaXRpdGVtX2F1ZGl0A0NSRUFURSBUQUJMRSBpdGVtX2F1ZGl0IChpZCBJTlRF",
    "R0VSIFBSSU1BUlkgS0VZLCBpdGVtX2lkIElOVEVHRVIgTk9UIE5VTEwsIGV2ZW50IFRFWFQgTk9UIE5VTEwpeAEHFxcX",
    "AYFPdGFibGVpdGVtc2l0ZW1zAkNSRUFURSBUQUJMRSBpdGVtcyAoaWQgSU5URUdFUiBQUklNQVJZIEtFWSwgc2t1IFRF",
    "WFQgTk9UIE5VTEwsIGFjdGl2ZSBJTlRFR0VSIE5PVCBOVUxMIERFRkFVTFQgMSkNAAAAAQFKAAFKAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACBMwQHGzkXCIIhdHJpZ2dlcnRyZ19pdGVtc19hZnRlcl9pbnNl",
    "cnRpdGVtc0NSRUFURSBUUklHR0VSIHRyZ19pdGVtc19hZnRlcl9pbnNlcnQgQUZURVIgSU5TRVJUIE9OIGl0ZW1zIEJF",
    "R0lOIElOU0VSVCBJTlRPIGl0ZW1fYXVkaXQgKGl0ZW1faWQsIGV2ZW50KSBWQUxVRVMgKE5FVy5pZCwgJ2luc2VydGVk",
    "Jyk7IEVORA==",
);

#[tokio::test]
async fn list_db_objects_ipc_sqlite_returns_exact_view_and_trigger_ddl_in_read_only_mode() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let db_path = dir.path().join("pro_objects.sqlite");
    let db_bytes = base64::engine::general_purpose::STANDARD
        .decode(SQLITE_VIEW_AND_TRIGGER_FIXTURE_B64)
        .unwrap();
    std::fs::write(&db_path, db_bytes).unwrap();

    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(db_path.to_string_lossy().to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    // Verify the live SQLite trigger fires on INSERT before locking into Read-Only mode.
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "INSERT INTO items (id, sku) VALUES (1, 'SKU-01');".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    let audit_check = execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "SELECT item_id, event FROM item_audit;".to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(audit_check.result.total_rows, 1);

    // Switch connection into strict Read-Only mode and verify inspection succeeds cleanly.
    set_connection_read_only_impl(&state, conn.connection_id, true)
        .await
        .unwrap();

    let objects = list_db_objects_ipc_impl(
        &state,
        ListDbObjectsRequest {
            connection_id: conn.connection_id,
            schema: None,
        },
    )
    .await
    .unwrap();

    assert!(objects.warnings.is_empty(), "{:?}", objects.warnings);
    assert!(objects.routines.is_empty());
    assert!(objects.sequences.is_empty());

    assert_eq!(objects.views.len(), 1);
    let view = &objects.views[0];
    assert_eq!(view.kind, DbObjectKind::View);
    assert_eq!(view.schema, "main");
    assert_eq!(view.name, "active_items_view");
    let view_ddl = view.definition.as_deref().unwrap();
    assert!(
        view_ddl.contains("CREATE VIEW active_items_view"),
        "{view_ddl}"
    );
    assert!(
        view_ddl.contains("SELECT id, sku FROM items WHERE active = 1"),
        "{view_ddl}"
    );

    assert_eq!(objects.triggers.len(), 1);
    let trigger = &objects.triggers[0];
    assert_eq!(trigger.kind, DbObjectKind::Trigger);
    assert_eq!(trigger.schema, "main");
    assert_eq!(trigger.name, "trg_items_after_insert");
    assert_eq!(trigger.table_name.as_deref(), Some("items"));
    let trig_ddl = trigger.definition.as_deref().unwrap();
    assert!(
        trig_ddl.contains("CREATE TRIGGER trg_items_after_insert"),
        "{trig_ddl}"
    );
    assert!(
        trig_ddl.contains("INSERT INTO item_audit (item_id, event) VALUES (NEW.id, 'inserted')"),
        "{trig_ddl}"
    );

    // Verify camelCase JSON DTO contract expected by the frontend.
    let json = serde_json::to_value(&objects).unwrap();
    assert_eq!(json["views"][0]["kind"], "view");
    assert_eq!(json["triggers"][0]["kind"], "trigger");
    assert_eq!(json["triggers"][0]["tableName"], "items");
    assert!(json["triggers"][0].get("returnType").is_some());

    // Explicit schema filter `"main"` matches, while an unknown schema returns empty.
    let main_only = list_db_objects_ipc_impl(
        &state,
        ListDbObjectsRequest {
            connection_id: conn.connection_id,
            schema: Some("main".to_string()),
        },
    )
    .await
    .unwrap();
    assert_eq!(main_only.views.len(), 1);
    assert_eq!(main_only.triggers.len(), 1);

    let other_schema = list_db_objects_ipc_impl(
        &state,
        ListDbObjectsRequest {
            connection_id: conn.connection_id,
            schema: Some("nonexistent_schema".to_string()),
        },
    )
    .await
    .unwrap();
    assert!(other_schema.views.is_empty());
    assert!(other_schema.triggers.is_empty());

    // Control characters in schema filter are rejected with InvalidInput.
    let bad_schema = list_db_objects_ipc_impl(
        &state,
        ListDbObjectsRequest {
            connection_id: conn.connection_id,
            schema: Some("main\0; DROP TABLE items".to_string()),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(bad_schema, CairnError::InvalidInput(_)));

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn list_active_sessions_ipc_includes_live_sqlite_and_redacts_tracked_operations() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let conn = connect_sqlite_impl(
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

    // Register a simulated in-flight cairn-tracked operation containing secret tokens.
    let tracked_req_id = Uuid::new_v4();
    state
        .register_cancel(tracked_req_id, conn.connection_id, CancellationToken::new())
        .await;
    state
        .register_tracked_operation(
            tracked_req_id,
            conn.connection_id,
            "active",
            "SELECT * FROM vault WHERE api_key=sk-live-top-secret-999 AND Authorization: Bearer tok_secret_abc123",
        )
        .await;

    let res = list_active_sessions_ipc_impl(
        &state,
        ListActiveSessionsRequest {
            connection_id: conn.connection_id,
        },
    )
    .await
    .unwrap();

    assert!(res.warnings.is_empty(), "{:?}", res.warnings);

    // 1. Cairn-tracked operation is present and strictly redacted.
    let tracked_session = res
        .sessions
        .iter()
        .find(|s| s.is_cairn_tracked)
        .expect("expected cairn-tracked active operation");
    assert_eq!(tracked_session.pid, format!("cairn:{tracked_req_id}"));
    assert_eq!(tracked_session.state, "active");
    assert!(tracked_session.duration_ms.is_some());
    assert!(
        !tracked_session
            .query_preview
            .contains("sk-live-top-secret-999"),
        "{}",
        tracked_session.query_preview
    );
    assert!(
        !tracked_session.query_preview.contains("tok_secret_abc123"),
        "{}",
        tracked_session.query_preview
    );
    assert!(
        tracked_session.query_preview.contains("[REDACTED]"),
        "{}",
        tracked_session.query_preview
    );

    // 2. Live SQLite PRAGMA database_list entry is present with is_cairn_tracked = false.
    let sqlite_session = res
        .sessions
        .iter()
        .find(|s| !s.is_cairn_tracked && s.database.as_deref() == Some("main"))
        .expect("expected SQLite main database session");
    assert_eq!(sqlite_session.state, "attached");
    assert!(sqlite_session
        .query_preview
        .contains("PRAGMA database_list"));

    // 3. Verify camelCase JSON DTO contract expected by the frontend.
    let json = serde_json::to_value(&res).unwrap();
    let arr = json["sessions"].as_array().unwrap();
    assert!(arr.iter().any(|s| {
        s["isCairnTracked"] == true
            && s.get("queryPreview").is_some()
            && s.get("durationMs").is_some()
    }));

    // 4. Cleanup removes tracked operation cleanly.
    state.remove_cancel(tracked_req_id).await;
    let after_cleanup = list_active_sessions_ipc_impl(
        &state,
        ListActiveSessionsRequest {
            connection_id: conn.connection_id,
        },
    )
    .await
    .unwrap();
    assert!(after_cleanup.sessions.iter().all(|s| !s.is_cairn_tracked));

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn ai_assist_pro_modes_inline_edit_index_advisor_migration_review_and_air_gap() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // Seed active SQLite session with sensitive row data that MUST NEVER be sent to AI.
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
            sql: "CREATE TABLE ledger_entries (\
                    id INTEGER PRIMARY KEY, \
                    account_code TEXT NOT NULL, \
                    amount_cents INTEGER NOT NULL, \
                    created_at TEXT NOT NULL\
                  ); \
                  INSERT INTO ledger_entries (id, account_code, amount_cents, created_at) \
                  VALUES (1, 'CONFIDENTIAL_ROW_VALUE_DO_NOT_TRANSMIT', 777666, '2026-12-14');"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // 1. Air-Gapped hard lock blocks external providers across ALL 3 new Pro AI modes.
    save_ai_config_impl(
        &state,
        SaveAiConfigRequest {
            provider: "anthropic".to_string(),
            model: Some("claude-sonnet-4-20250514".to_string()),
            base_url: None,
            aws_region: None,
            aws_access_key_id: None,
            max_tokens: Some(1024),
            include_schema_context: Some(true),
            api_key: Some("sk-ant-test-airgap-key".to_string()),
            aws_secret_access_key: None,
            aws_session_token: None,
            clear_secrets: None,
        },
    )
    .await
    .unwrap();

    update_app_settings_impl(
        &state,
        AppSettings {
            air_gapped: true,
            ..get_app_settings_impl(&state).unwrap()
        },
    )
    .unwrap();

    for task in [
        AiTaskKind::InlineEdit,
        AiTaskKind::IndexAdvisor,
        AiTaskKind::MigrationReview,
    ] {
        let err = ai_assist_impl(
            &state,
            AiAssistRequest {
                session_id: Some(conn.connection_id.to_string()),
                task_kind: task,
                prompt: "Analyze schema safely".to_string(),
                history: Vec::new(),
                current_sql: Some("SELECT id FROM ledger_entries;".to_string()),
                error_message: None,
                explain_plan_summary: None,
                locale: Some("en".to_string()),
                include_schema_context: Some(true),
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, CairnError::PolicyDenied(_)),
            "expected PolicyDenied in Air-Gapped mode for {task:?}, got {err:?}"
        );
    }

    // 2. Switch to loopback OpenAI-compatible provider (allowed even in Air-Gapped mode!).
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let port = spawn_mock_ai_server(
        Arc::clone(&captured),
        vec![
            // Response 0: InlineEdit
            "Added LIMIT and explicit column projection:\n```sql\nSELECT id, account_code, amount_cents FROM ledger_entries ORDER BY created_at DESC LIMIT 25;\n```".to_string(),
            // Response 1: IndexAdvisor (DDL + safe read rewrite)
            "Create composite index for created_at filtering:\n```sql\nCREATE INDEX idx_ledger_acct_created ON ledger_entries (account_code, created_at);\n```\nRead rewrite:\n```sql\nSELECT id, amount_cents FROM ledger_entries WHERE account_code = 'OPS' ORDER BY created_at DESC LIMIT 50;\n```".to_string(),
            // Response 2: MigrationReview (DDL + destructive drop + diagnostic check)
            "Zero-downtime expand step:\n```sql\nALTER TABLE ledger_entries ADD COLUMN currency TEXT DEFAULT 'USD';\n```\nRollback DDL:\n```sql\nDROP INDEX IF EXISTS idx_ledger_currency;\n```\nVerification check:\n```sql\nSELECT COUNT(*) FROM ledger_entries WHERE currency IS NULL;\n```".to_string(),
        ],
    )
    .await;

    save_ai_config_impl(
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

    // 3. InlineEdit E2E
    let inline_resp = ai_assist_impl(
        &state,
        AiAssistRequest {
            session_id: Some(conn.connection_id.to_string()),
            task_kind: AiTaskKind::InlineEdit,
            prompt: "Project explicit columns and limit to 25 rows".to_string(),
            history: Vec::new(),
            current_sql: Some(
                "SELECT * FROM ledger_entries; -- password=inline_secret_must_redact".to_string(),
            ),
            error_message: None,
            explain_plan_summary: None,
            locale: Some("en".to_string()),
            include_schema_context: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(inline_resp.context_summary.rows_sent, 0);
    assert_eq!(inline_resp.context_summary.tables_included, 1);
    assert_eq!(inline_resp.suggested_queries.len(), 1);
    assert_eq!(inline_resp.suggested_queries[0].safety, AiQuerySafety::Read);
    assert!(inline_resp.suggested_queries[0].can_auto_run_read_only);

    // 4. IndexAdvisor E2E (DDL MUST be non-auto-runnable; EXPLAIN plan sent; 0 rows sent)
    let index_resp = ai_assist_impl(
        &state,
        AiAssistRequest {
            session_id: Some(conn.connection_id.to_string()),
            task_kind: AiTaskKind::IndexAdvisor,
            prompt: "Recommend indexes for recent account ledger lookups".to_string(),
            history: Vec::new(),
            current_sql: Some(
                "SELECT id, amount_cents FROM ledger_entries WHERE account_code = 'OPS' ORDER BY created_at DESC;"
                    .to_string(),
            ),
            error_message: None,
            explain_plan_summary: Some("SCAN ledger_entries USING TEMP B-TREE FOR ORDER BY".to_string()),
            locale: Some("en".to_string()),
            include_schema_context: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(index_resp.context_summary.rows_sent, 0);
    assert_eq!(index_resp.suggested_queries.len(), 2);
    assert_eq!(index_resp.suggested_queries[0].safety, AiQuerySafety::Ddl);
    assert!(
        !index_resp.suggested_queries[0].can_auto_run_read_only,
        "IndexAdvisor CREATE INDEX DDL MUST NEVER be auto-runnable"
    );
    assert_eq!(index_resp.suggested_queries[1].safety, AiQuerySafety::Read);
    assert!(index_resp.suggested_queries[1].can_auto_run_read_only);

    // 5. MigrationReview E2E (ALL suggested blocks MUST be non-auto-runnable; 0 rows sent)
    let migration_resp = ai_assist_impl(
        &state,
        AiAssistRequest {
            session_id: Some(conn.connection_id.to_string()),
            task_kind: AiTaskKind::MigrationReview,
            prompt: "Review locking hazards and provide rollback DDL".to_string(),
            history: Vec::new(),
            current_sql: Some(
                "ALTER TABLE ledger_entries ADD COLUMN currency TEXT NOT NULL; DROP TABLE old_ledger;"
                    .to_string(),
            ),
            error_message: None,
            explain_plan_summary: None,
            locale: Some("en".to_string()),
            include_schema_context: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(migration_resp.context_summary.rows_sent, 0);
    assert_eq!(migration_resp.suggested_queries.len(), 3);
    assert_eq!(
        migration_resp.suggested_queries[0].safety,
        AiQuerySafety::Ddl
    );
    assert_eq!(
        migration_resp.suggested_queries[1].safety,
        AiQuerySafety::Destructive
    );
    assert!(
        migration_resp
            .suggested_queries
            .iter()
            .all(|q| !q.can_auto_run_read_only),
        "MigrationReview outputs MUST NEVER be auto-runnable: {:#?}",
        migration_resp.suggested_queries
    );

    // 6. Verify ALL 3 wire payloads sent schema metadata, scrubbed secrets, and ZERO row values!
    let payloads = captured.lock().unwrap().clone();
    assert_eq!(payloads.len(), 3);
    for (idx, body) in payloads.iter().enumerate() {
        assert!(
            body.contains("ledger_entries"),
            "payload {idx} missing schema metadata"
        );
        assert!(
            !body.contains("CONFIDENTIAL_ROW_VALUE_DO_NOT_TRANSMIT"),
            "payload {idx} leaked table row text!"
        );
        assert!(
            !body.contains("777666"),
            "payload {idx} leaked table row numeric value!"
        );
    }
    assert!(
        !payloads[0].contains("inline_secret_must_redact"),
        "InlineEdit payload must redact inline secrets"
    );
    assert!(payloads[1].contains("SCAN ledger_entries USING TEMP B-TREE"));
    assert!(payloads[2].contains("Schema Diff migration DDL to review"));

    disconnect_source_impl(&state, conn.connection_id)
        .await
        .unwrap();
}
