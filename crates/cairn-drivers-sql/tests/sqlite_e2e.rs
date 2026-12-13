use std::io::Cursor;
use std::time::Duration;

use arrow_array::{Array, Float64Array, Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext, RelationalDriver,
    RelationalExecutionOutcome,
};
use cairn_drivers_sql::SqliteDriver;
use tempfile::tempdir;
use uuid::Uuid;

#[tokio::test]
async fn sqlite_e2e_introspect_large_arrow_spill_and_bigint_fidelity() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("sample.db");
    let spill_dir = dir.path().join("spill");

    let driver = SqliteDriver::open_file(&db_path, false, Some(spill_dir.clone())).unwrap();
    assert_eq!(driver.engine_id(), EngineId::Sqlite);

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.server_version.unwrap().starts_with("SQLite"));

    let rel = driver.relational().unwrap();

    // Create schema + index
    rel.execute_query(
        &ctx,
        "CREATE TABLE ledger (id INTEGER PRIMARY KEY, big_id INTEGER NOT NULL, amount REAL, note TEXT)",
    )
    .await
    .unwrap();
    rel.execute_query(&ctx, "CREATE INDEX idx_ledger_big_id ON ledger(big_id)")
        .await
        .unwrap();

    // Insert 5,000 rows via recursive CTE (crosses STREAM_BATCH_ROWS=4096 boundary) including > 2^53 BigInt!
    let inserted = rel
        .execute_query(
            &ctx,
            "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 5000) \
             INSERT INTO ledger(id, big_id, amount, note) \
             SELECT x, 9007199254740993 + x, x * 1.5, 'note-' || x FROM cnt",
        )
        .await
        .unwrap();
    match inserted {
        RelationalExecutionOutcome::Affected { rows_affected, .. } => {
            assert_eq!(rows_affected, 5000);
        }
        RelationalExecutionOutcome::ResultSet { .. } => panic!("expected Affected outcome"),
    }

    // Introspect schema
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces.len(), 1);
    assert_eq!(schema.namespaces[0].tables.len(), 1);
    let table = &schema.namespaces[0].tables[0];
    assert_eq!(table.name, "ledger");
    assert_eq!(table.columns.len(), 4);
    assert!(table.columns[0].is_primary_key);
    assert!(table.indexes.iter().any(|i| i.name == "idx_ledger_big_id"));

    // Query all 5,000 rows -> spilled to 0600 Arrow IPC file
    let outcome = rel
        .execute_query(
            &ctx,
            "SELECT id, big_id, amount, note FROM ledger ORDER BY id ASC",
        )
        .await
        .unwrap();

    let (handle, columns) = match outcome {
        RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } => (handle, columns),
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet outcome"),
    };

    assert_eq!(handle.total_rows, 5000);
    assert_eq!(columns.len(), 4);
    assert_eq!(columns[1].data_type, "Int64");
    let spill_path = handle.file_path.clone();
    assert!(spill_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&spill_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Fetch slice crossing batch boundary (offset 4090, limit 20 -> ids 4091..4110)
    let ipc_bytes = handle.read_slice_ipc(4090, 20).unwrap();
    let reader = StreamReader::try_new(Cursor::new(ipc_bytes), None).unwrap();

    let mut ids = Vec::new();
    let mut big_ids = Vec::new();
    let mut amounts = Vec::new();
    let mut notes = Vec::new();

    for batch_res in reader {
        let batch = batch_res.unwrap();
        let id_col = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let big_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let amt_col = batch
            .column(2)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        let note_col = batch
            .column(3)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();

        for i in 0..batch.num_rows() {
            ids.push(id_col.value(i));
            big_ids.push(big_col.value(i));
            amounts.push(amt_col.value(i));
            notes.push(note_col.value(i).to_string());
        }
    }

    assert_eq!(ids.len(), 20);
    assert_eq!(ids[0], 4091);
    assert_eq!(ids[19], 4110);
    // Exact 64-bit integer precision preserved (> Number.MAX_SAFE_INTEGER)
    assert_eq!(big_ids[0], 9_007_199_254_740_993_i64 + 4091);
    assert_eq!(big_ids[19], 9_007_199_254_740_993_i64 + 4110);
    assert!((amounts[0] - 4091.0 * 1.5).abs() < 1e-6);
    assert_eq!(notes[0], "note-4091");

    drop(handle);
    assert!(!spill_path.exists());
}

#[tokio::test]
async fn sqlite_read_only_mode_blocks_writes_at_engine_level() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("readonly.db");
    let spill_dir = dir.path().join("spill");

    {
        let rw = SqliteDriver::open_file(&db_path, false, Some(spill_dir.clone())).unwrap();
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
        rw.execute_query(
            &ctx,
            "CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT)",
        )
        .await
        .unwrap();
        rw.execute_query(&ctx, "INSERT INTO items(id, val) VALUES (1, 'ok')")
            .await
            .unwrap();
    }

    let ro = SqliteDriver::open_file(&db_path, true, Some(spill_dir)).unwrap();
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);

    // Reads work cleanly
    let read_res = ro
        .execute_query(&ctx, "SELECT id, val FROM items")
        .await
        .unwrap();
    assert!(matches!(
        read_res,
        RelationalExecutionOutcome::ResultSet { .. }
    ));

    // Writes fail at SQLite engine level (SQLITE_OPEN_READ_ONLY + PRAGMA query_only)
    let write_err = ro
        .execute_query(&ctx, "INSERT INTO items(id, val) VALUES (2, 'blocked')")
        .await
        .unwrap_err();
    assert!(
        matches!(write_err, CairnError::ReadOnlyViolation(_)),
        "expected ReadOnlyViolation, got: {write_err:?}"
    );
}

#[tokio::test]
async fn sqlite_cancel_query_interrupts_long_running_cte() {
    let dir = tempdir().unwrap();
    let driver = std::sync::Arc::new(
        SqliteDriver::open_in_memory(false, Some(dir.path().to_path_buf())).unwrap(),
    );
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let cancel_token = ctx.cancel.clone();

    let driver_for_task = std::sync::Arc::clone(&driver);
    let query_task = tokio::spawn(async move {
        driver_for_task
            .execute_query(
                &ctx,
                "WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM r WHERE x < 50000000) \
                 SELECT count(*) FROM r",
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(25)).await;
    cancel_token.cancel();

    let result = query_task.await.unwrap();
    assert!(
        matches!(result, Err(CairnError::Cancelled)),
        "expected CairnError::Cancelled, got: {result:?}"
    );
}

#[tokio::test]
async fn sqlite_mixed_affinity_after_4096_rows_widens_gracefully_without_crashing() {
    let dir = tempdir().unwrap();
    let driver = SqliteDriver::open_in_memory(false, Some(dir.path().to_path_buf())).unwrap();
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let rel = driver.relational().unwrap();

    rel.execute_query(
        &ctx,
        "CREATE TABLE mixed_tbl (id INTEGER PRIMARY KEY, dynamic_col)",
    )
    .await
    .unwrap();

    // First 4,100 rows store strictly INTEGER in dynamic_col (exceeding STREAM_BATCH_ROWS=4096).
    rel.execute_query(
        &ctx,
        "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 4100) \
         INSERT INTO mixed_tbl(id, dynamic_col) SELECT x, x * 10 FROM cnt",
    )
    .await
    .unwrap();

    // Subsequent rows store TEXT, REAL, BLOB, and NULL in the same column.
    rel.execute_query(
        &ctx,
        "INSERT INTO mixed_tbl(id, dynamic_col) VALUES \
         (4101, 'hello-mixed'), \
         (4102, 3.25), \
         (4103, X'CAFE'), \
         (4104, NULL)",
    )
    .await
    .unwrap();

    let outcome = rel
        .execute_query(
            &ctx,
            "SELECT id, dynamic_col FROM mixed_tbl ORDER BY id ASC",
        )
        .await
        .unwrap();

    let (handle, columns) = match outcome {
        RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } => (handle, columns),
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };

    assert_eq!(handle.total_rows, 4104);
    assert_eq!(columns[1].data_type, "Utf8");

    // Verify first row preserved after widening re-spill
    let first_bytes = handle.read_slice_ipc(0, 1).unwrap();
    let mut first_reader = StreamReader::try_new(Cursor::new(first_bytes), None).unwrap();
    let first_batch = first_reader.next().unwrap().unwrap();
    let first_dyn = first_batch
        .column(1)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(first_dyn.value(0), "10");

    // Verify mixed rows after boundary (4100..4104)
    let tail_bytes = handle.read_slice_ipc(4100, 4).unwrap();
    let tail_reader = StreamReader::try_new(Cursor::new(tail_bytes), None).unwrap();
    let mut tail_vals: Vec<Option<String>> = Vec::new();
    for batch_res in tail_reader {
        let batch = batch_res.unwrap();
        let dyn_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            if dyn_col.is_null(i) {
                tail_vals.push(None);
            } else {
                tail_vals.push(Some(dyn_col.value(i).to_string()));
            }
        }
    }
    assert_eq!(
        tail_vals,
        vec![
            Some("hello-mixed".to_string()),
            Some("3.25".to_string()),
            Some("0xcafe".to_string()),
            None,
        ]
    );
}

#[tokio::test]
async fn sqlite_foreign_keys_table_ddl_and_dynamic_read_only_toggle() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("fk_ddl.db");
    let spill_dir = dir.path().join("spill");

    let driver = SqliteDriver::open_file(&db_path, false, Some(spill_dir.clone())).unwrap();
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let rel = driver.relational().unwrap();

    rel.execute_query(
        &ctx,
        "CREATE TABLE authors (id INTEGER PRIMARY KEY, name TEXT)",
    )
    .await
    .unwrap();
    rel.execute_query(
        &ctx,
        "CREATE TABLE books (id INTEGER PRIMARY KEY, author_id INTEGER NOT NULL REFERENCES authors(id), title TEXT)",
    )
    .await
    .unwrap();

    // Foreign key introspection
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    let books = schema.namespaces[0]
        .tables
        .iter()
        .find(|t| t.name == "books")
        .unwrap();
    assert_eq!(books.foreign_keys.len(), 1);
    assert_eq!(books.foreign_keys[0].columns, vec!["author_id"]);
    assert_eq!(books.foreign_keys[0].referenced_table, "authors");
    assert_eq!(books.foreign_keys[0].referenced_columns, vec!["id"]);

    // DDL retrieval
    let ddl = rel
        .get_table_ddl(&ctx, Some("main"), "books")
        .await
        .unwrap();
    assert!(ddl.contains("CREATE TABLE books"));
    assert!(ddl.contains("REFERENCES authors(id)"));

    // Dynamic read-only toggle on RW handle
    rel.set_read_only(true).await.unwrap();
    assert!(driver.is_read_only());
    let blocked = rel
        .execute_query(&ctx, "INSERT INTO authors(id, name) VALUES (1, 'Blocked')")
        .await
        .unwrap_err();
    assert!(matches!(blocked, CairnError::ReadOnlyViolation(_)));

    rel.set_read_only(false).await.unwrap();
    assert!(!driver.is_read_only());
    rel.execute_query(&ctx, "INSERT INTO authors(id, name) VALUES (1, 'Allowed')")
        .await
        .unwrap();

    // File opened with SQLITE_OPEN_READ_ONLY cannot escalate to read-write
    let ro_driver = SqliteDriver::open_file(&db_path, true, Some(spill_dir)).unwrap();
    let escalate_err = ro_driver
        .relational()
        .unwrap()
        .set_read_only(false)
        .await
        .unwrap_err();
    assert!(matches!(escalate_err, CairnError::ReadOnlyViolation(_)));
}

#[tokio::test]
async fn sqlite_list_databases_server_metrics_and_structured_explain() {
    let dir = tempdir().unwrap();
    let driver = SqliteDriver::open_in_memory(false, Some(dir.path().to_path_buf())).unwrap();
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let rel = driver.relational().unwrap();

    rel.execute_query(
        &ctx,
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer TEXT, total REAL)",
    )
    .await
    .unwrap();
    rel.execute_query(&ctx, "CREATE INDEX idx_orders_customer ON orders(customer)")
        .await
        .unwrap();

    let dbs = rel.list_databases(&ctx).await.unwrap();
    assert!(dbs.iter().any(|d| d == "main"));

    let metrics = rel.server_metrics(&ctx).await.unwrap();
    assert_eq!(metrics.engine, EngineId::Sqlite);
    assert!(metrics.metrics.iter().any(|m| m.key == "page_count"));
    assert!(metrics.metrics.iter().any(|m| m.key == "page_size"));
    assert!(metrics.metrics.iter().any(|m| m.key == "journal_mode"));

    // Unindexed query triggers FULL_TABLE_SCAN warning; SQLite EXPLAIN QUERY PLAN never
    // executes the query so `analyzed` MUST remain `false` even when caller passes `true`.
    let scan_plan = rel
        .explain_structured(&ctx, "SELECT * FROM orders WHERE total > 10", true)
        .await
        .unwrap();
    assert_eq!(scan_plan.engine, EngineId::Sqlite);
    assert!(!scan_plan.analyzed);
    assert!(!scan_plan.root_nodes.is_empty());
    assert!(scan_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN"));

    // Already-prefixed EXPLAIN QUERY PLAN does not double-prefix
    let idx_plan = rel
        .explain_structured(
            &ctx,
            "EXPLAIN QUERY PLAN SELECT * FROM orders WHERE customer = 'Alice'",
            false,
        )
        .await
        .unwrap();
    assert!(!idx_plan.root_nodes.is_empty());
    assert_eq!(
        idx_plan.root_nodes[0].index_name.as_deref(),
        Some("idx_orders_customer")
    );

    // Table Info summary returns exact COUNT(*), DDL, and engine metadata
    rel.execute_query(
        &ctx,
        "INSERT INTO orders(id, customer, total) VALUES (1, 'Alice', 19.5), (2, 'Bob', 42.0)",
    )
    .await
    .unwrap();
    let info = rel
        .get_table_info(&ctx, Some("main"), "orders")
        .await
        .unwrap();
    assert_eq!(info.table_name, "orders");
    assert_eq!(info.namespace.as_deref(), Some("main"));
    assert_eq!(info.table_type, "table");
    assert_eq!(info.exact_row_count, Some(2));
    assert_eq!(info.engine_name.as_deref(), Some("SQLite"));
    assert!(info
        .ddl
        .as_deref()
        .unwrap_or("")
        .contains("CREATE TABLE orders"));

    // Multi-byte UTF-8 comment in explain_structured must never panic
    let utf8_plan = rel
        .explain_structured(&ctx, "-- 日本語コメント\nSELECT * FROM orders", false)
        .await
        .unwrap();
    assert!(!utf8_plan.root_nodes.is_empty());

    // ATTACH DATABASE is blocked at SQLite C engine level (SQLITE_LIMIT_ATTACHED = 0) even in RW mode
    let attach_err = rel
        .execute_query(&ctx, "ATTACH DATABASE ':memory:' AS leaked")
        .await
        .unwrap_err();
    assert!(
        !matches!(attach_err, CairnError::Cancelled),
        "ATTACH DATABASE must be rejected by SQLITE_LIMIT_ATTACHED=0"
    );

    // Per-context Read-Only blocks writes & PRAGMA query_only = OFF even on RW connection
    let ro_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);
    let ro_pragma_err = rel
        .execute_query(&ro_ctx, "PRAGMA query_only = OFF")
        .await
        .unwrap_err();
    assert!(matches!(ro_pragma_err, CairnError::ReadOnlyViolation(_)));

    let ro_insert_err = rel
        .execute_query(
            &ro_ctx,
            "INSERT INTO orders(id, customer, total) VALUES (3, 'Eve', 1.0)",
        )
        .await
        .unwrap_err();
    assert!(matches!(ro_insert_err, CairnError::ReadOnlyViolation(_)));

    // Multi-statement script executes all statements instead of truncating after statement 1
    let multi = rel
        .execute_query(
            &ctx,
            "INSERT INTO orders(id, customer, total) VALUES (3, 'Carol', 10.0); \
             SELECT COUNT(*) AS cnt FROM orders;",
        )
        .await
        .unwrap();
    match multi {
        RelationalExecutionOutcome::ResultSet { handle, .. } => {
            assert_eq!(handle.total_rows, 1);
        }
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    }

    driver.disconnect().await.unwrap();
}
