use std::io::Cursor;
use std::time::Duration;

use arrow_array::{Float64Array, Int64Array, StringArray};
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
