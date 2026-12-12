use std::io::Cursor;

use arrow_array::{Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{CairnError, EnvironmentTag};
use cairn_desktop_lib::commands::{
    close_result_session_impl, connect_sqlite_impl, disconnect_source_impl, execute_sql_impl,
    fetch_arrow_page_impl, introspect_sqlite_impl, ConnectSqliteRequest, ExecuteSqlRequest,
};
use cairn_desktop_lib::state::AppState;
use tempfile::tempdir;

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
