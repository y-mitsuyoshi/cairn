use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arrow_array::{BooleanArray, Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext,
    RelationalExecutionOutcome, SqlDialect,
};
use cairn_plugin_host::{
    compute_file_sha256, verify_plugin_manifest, PluginManifest, SidecarDriver,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

fn spanner_bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cairn-plugin-spanner"))
}

#[tokio::test]
async fn spanner_sidecar_e2e_manifest_arrow_ipc_interleaved_and_crash_isolation() {
    let dir = tempdir().unwrap();
    let bin = spanner_bin_path();
    let real_sha256 = compute_file_sha256(&bin).unwrap();

    // 1. Tampered SHA-256 MUST be rejected before process launch
    let bad_manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: bin.clone(),
        expected_sha256: Some("0".repeat(64)),
        engine: EngineId::CloudSpanner,
        requires_external_network: true,
    };
    assert!(matches!(
        verify_plugin_manifest(&bad_manifest, false),
        Err(CairnError::PolicyDenied(_))
    ));

    // 2. Air-Gapped mode MUST block external-network cloud plugin launch
    let cloud_manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: bin.clone(),
        expected_sha256: Some(real_sha256.clone()),
        engine: EngineId::CloudSpanner,
        requires_external_network: true,
    };
    assert!(matches!(
        verify_plugin_manifest(&cloud_manifest, true),
        Err(CairnError::PolicyDenied(_))
    ));

    // 3. Local emulator manifest succeeds even under Air-Gapped mode with verified SHA-256
    let emu_manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: bin,
        expected_sha256: Some(real_sha256),
        engine: EngineId::CloudSpanner,
        requires_external_network: false,
    };

    let driver = SidecarDriver::spawn_and_connect(
        emu_manifest,
        true,
        serde_json::json!({
            "projectId": "cairn-demo",
            "instanceId": "dev-instance",
            "databaseId": "music-db",
            "dialect": "google_sql",
            "readOnly": true,
            "staleReadSecs": 15,
            "emulatorHost": "mock://local"
        }),
        SqlDialect::SpannerGoogleSql,
        Some(dir.path().to_path_buf()),
    )
    .await
    .unwrap();

    assert_eq!(driver.engine_id(), EngineId::CloudSpanner);
    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Production, true);

    // 4. Ping verifies dialect + Stale Read + Read-Only metadata
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.server_version.unwrap().contains("GoogleSQL"));
    assert!(health.detail.unwrap().contains("stale_read=15s"));

    // 5. Introspect schema verifies Interleaved Tables parent-child relation & parent_table
    let rel = driver.relational().unwrap();
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    let tables = &schema.namespaces[0].tables;
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].name, "Singers");
    assert_eq!(tables[0].parent_table, None);
    assert_eq!(tables[1].name, "Albums");
    assert_eq!(tables[1].parent_table.as_deref(), Some("Singers"));
    assert!(tables[1].kind.contains("interleaved_table(parent=Singers)"));

    // 5b. Structured EXPLAIN PLAN / PROFILE on mock Spanner sidecar
    let plan = rel
        .explain_structured(&ctx, "SELECT * FROM Singers", true)
        .await
        .unwrap();
    assert_eq!(plan.engine, EngineId::CloudSpanner);
    assert!(plan.analyzed);
    assert!(!plan.root_nodes.is_empty());
    assert_eq!(plan.execution_time_ms, Some(1.2));

    // 6. Execute SELECT -> streams 0x02 Arrow IPC over stdio into 0600 ArrowPageHandle
    let outcome = rel
        .execute_query(&ctx, "SELECT SingerId, FirstName, LastName FROM Singers")
        .await
        .unwrap();

    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } => {
            assert_eq!(columns.len(), 3);
            assert_eq!(handle.total_rows, 3);
            handle
        }
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };

    let spill_path = handle.file_path.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&spill_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let slice_bytes = handle.read_slice_ipc(1, 2).unwrap();
    let reader = StreamReader::try_new(Cursor::new(slice_bytes), None).unwrap();
    let mut ids = Vec::new();
    let mut names = Vec::new();
    for batch_res in reader {
        let batch = batch_res.unwrap();
        let id_col = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let fn_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            ids.push(id_col.value(i));
            names.push(fn_col.value(i).to_string());
        }
    }
    assert_eq!(ids, vec![9_007_199_254_740_993_i64, 3]);
    assert_eq!(names, vec!["Kenji", "Amara"]);
    drop(handle);
    assert!(!spill_path.exists());

    // 7. ReadOnlyTransaction blocks non-read statements inside Spanner sidecar
    let ro_err = rel
        .execute_query(&ctx, "DELETE FROM Singers WHERE SingerId = 1")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    // 8. Crash isolation: killing child process reports SidecarCrashed cleanly without panicking host
    driver.terminate_child().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let crash_err = driver.ping(&ctx).await.unwrap_err();
    assert!(
        matches!(crash_err, CairnError::SidecarCrashed(_)),
        "expected SidecarCrashed, got: {crash_err:?}"
    );
}

#[tokio::test]
async fn spanner_sidecar_preserves_zero_row_schema_supports_cancel_ddl_and_read_only_toggle() {
    let dir = tempdir().unwrap();
    let bin = spanner_bin_path();
    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: bin,
        expected_sha256: None,
        engine: EngineId::CloudSpanner,
        requires_external_network: false,
    };

    let driver = Arc::new(
        SidecarDriver::spawn_and_connect(
            manifest,
            true,
            serde_json::json!({
                "projectId": "cairn-demo",
                "instanceId": "dev-inst",
                "databaseId": "music-db",
                "dialect": "google_sql",
                "readOnly": true,
                "emulatorHost": "mock://local"
            }),
            SqlDialect::SpannerGoogleSql,
            Some(dir.path().to_path_buf()),
        )
        .await
        .unwrap(),
    );

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let rel = driver.relational().unwrap();

    // 1. 0-row SELECT preserves full Arrow schema (3 fields, not Schema::empty())
    let empty_outcome = rel
        .execute_query(
            &ctx,
            "SELECT SingerId, FirstName, LastName FROM Singers WHERE 1 = 0",
        )
        .await
        .unwrap();
    match empty_outcome {
        RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } => {
            assert_eq!(handle.total_rows, 0);
            assert_eq!(columns.len(), 3);
            assert_eq!(handle.schema.fields().len(), 3);
            assert_eq!(handle.schema.field(0).name(), "SingerId");
            assert_eq!(handle.schema.field(1).name(), "FirstName");
            assert_eq!(handle.schema.field(2).name(), "LastName");
        }
        RelationalExecutionOutcome::Affected { .. } => panic!("expected 0-row ResultSet"),
    }

    // 2. Cooperative cancellation via ctx.cancel -> `driver.cancel` notification
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let cancel_tok = cancel_ctx.cancel.clone();
    let driver_clone = Arc::clone(&driver);
    let slow_task = tokio::spawn(async move {
        driver_clone
            .relational()
            .unwrap()
            .execute_query(
                &cancel_ctx,
                "/* sleep_ms=5000 */ SELECT SingerId FROM Singers",
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    cancel_tok.cancel();
    let cancelled_res = tokio::time::timeout(Duration::from_secs(2), slow_task)
        .await
        .expect("cancel must return promptly")
        .unwrap();
    assert!(
        matches!(cancelled_res, Err(CairnError::Cancelled)),
        "expected Cancelled, got: {cancelled_res:?}"
    );

    // 3. Session remains healthy after cancel; DDL, table_info & dynamic set_read_only work cleanly
    let ddl = rel.get_table_ddl(&ctx, None, "Albums").await.unwrap();
    assert!(ddl.contains("CREATE TABLE `Albums`"));
    assert!(ddl.contains("INTERLEAVE IN PARENT `Singers`"));

    let info = rel.get_table_info(&ctx, None, "Albums").await.unwrap();
    assert_eq!(info.table_name, "Albums");
    assert_eq!(info.exact_row_count, Some(2));
    assert_eq!(info.parent_table.as_deref(), Some("Singers"));
    assert!(info
        .ddl
        .as_deref()
        .unwrap_or("")
        .contains("INTERLEAVE IN PARENT `Singers`"));

    rel.set_read_only(false).await.unwrap();
    let rw_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let write_res = rel
        .execute_query(
            &rw_ctx,
            "UPDATE Singers SET FirstName = 'El' WHERE SingerId = 1",
        )
        .await
        .unwrap();
    assert!(matches!(
        write_res,
        RelationalExecutionOutcome::Affected {
            rows_affected: 1,
            ..
        }
    ));

    rel.set_read_only(true).await.unwrap();
    let ro_err = rel
        .execute_query(&rw_ctx, "DELETE FROM Singers WHERE SingerId = 1")
        .await
        .unwrap_err();
    assert!(matches!(ro_err, CairnError::ReadOnlyViolation(_)));

    driver.disconnect().await.unwrap();
}

#[tokio::test]
async fn spanner_sidecar_speaks_real_rest_v1_emulator_protocol_end_to_end() {
    let dir = tempdir().unwrap();
    let recorded_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_srv = Arc::clone(&recorded_paths);

    // Minimal in-process Cloud Spanner REST v1 HTTP/1.1 emulator server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let log = Arc::clone(&recorded_srv);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let h_str = String::from_utf8_lossy(&raw[..pos]);
                            for hline in h_str.lines() {
                                if let Some((k, v)) = hline.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                                    }
                                }
                            }
                            header_end = Some(pos + 4);
                        }
                    }
                    if let Some(he) = header_end {
                        if raw.len() >= he + content_len {
                            break;
                        }
                    }
                }
                if raw.is_empty() {
                    return;
                }
                let req_text = String::from_utf8_lossy(&raw);
                let first_line = req_text.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let body = req_text.split("\r\n\r\n").nth(1).unwrap_or("");

                if let Ok(mut guard) = log.lock() {
                    guard.push(format!("{method} {path}"));
                }

                let response_json = if method == "POST" && path.ends_with("/sessions") {
                    serde_json::json!({
                        "name": "projects/emu-p/instances/emu-i/databases/emu-d/sessions/s1"
                    })
                } else if method == "DELETE" && path.ends_with("/sessions/s1") {
                    serde_json::json!({})
                } else if method == "PATCH" && path.ends_with("/ddl") {
                    serde_json::json!({
                        "name": "projects/emu-p/instances/emu-i/databases/emu-d/operations/ddl1",
                        "done": true
                    })
                } else if method == "POST" && path.ends_with(":executeSql") {
                    let parsed_body: serde_json::Value =
                        serde_json::from_str(body).unwrap_or_default();
                    let sql = parsed_body
                        .get("sql")
                        .and_then(|s| s.as_str())
                        .unwrap_or("");
                    let query_mode = parsed_body
                        .get("queryMode")
                        .and_then(|s| s.as_str())
                        .unwrap_or("NORMAL");
                    if query_mode == "PLAN" || query_mode == "PROFILE" {
                        serde_json::json!({
                            "stats": {
                                "queryPlan": {
                                    "planNodes": [
                                        {
                                            "index": 0,
                                            "kind": "RELATIONAL",
                                            "displayName": "Distributed Union",
                                            "childLinks": [{ "childIndex": 1 }]
                                        },
                                        {
                                            "index": 1,
                                            "kind": "RELATIONAL",
                                            "displayName": "Table Scan",
                                            "metadata": {
                                                "scan_target": "Singers",
                                                "scan_type": "TableScan"
                                            },
                                            "childLinks": [],
                                            "executionStats": {
                                                "rows": { "total": "1" },
                                                "latency": { "total": "2.5", "unit": "msecs" }
                                            }
                                        }
                                    ]
                                },
                                "queryStats": {
                                    "elapsed_time": "2.5 msecs"
                                }
                            }
                        })
                    } else if sql.contains("SLOW_REST_QUERY") {
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        serde_json::json!({})
                    } else if sql.contains("INFORMATION_SCHEMA.TABLES") {
                        serde_json::json!({
                            "rows": [
                                ["Singers", "BASE TABLE", null],
                                ["Albums", "BASE TABLE", "Singers"]
                            ]
                        })
                    } else if sql.contains("INFORMATION_SCHEMA.COLUMNS") {
                        serde_json::json!({
                            "rows": [
                                ["Singers", "SingerId", "INT64", "NO", null],
                                ["Albums", "SingerId", "INT64", "NO", null],
                                ["Albums", "AlbumId", "INT64", "NO", null]
                            ]
                        })
                    } else if sql.contains("INFORMATION_SCHEMA.INDEXES") {
                        serde_json::json!({
                            "rows": [
                                ["Singers", "PRIMARY_KEY", true, "SingerId"],
                                ["Albums", "PRIMARY_KEY", true, "SingerId"],
                                ["Albums", "PRIMARY_KEY", true, "AlbumId"]
                            ]
                        })
                    } else if sql.trim() == "SELECT 1" {
                        serde_json::json!({
                            "metadata": { "rowType": { "fields": [{ "name": "c", "type": { "code": "INT64" } }] } },
                            "rows": [["1"]]
                        })
                    } else {
                        // Verify stale read option arrived on wire!
                        assert_eq!(
                            parsed_body["transaction"]["singleUse"]["readOnly"]["exactStaleness"],
                            "15s"
                        );
                        serde_json::json!({
                            "metadata": {
                                "rowType": {
                                    "fields": [
                                        { "name": "SingerId", "type": { "code": "INT64" } },
                                        { "name": "FirstName", "type": { "code": "STRING" } },
                                        { "name": "Active", "type": { "code": "BOOL" } }
                                    ]
                                }
                            },
                            "rows": [
                                ["9007199254740993", "RestEmulatorUser", true]
                            ]
                        })
                    }
                } else {
                    serde_json::json!({})
                };

                let payload = response_json.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let manifest = PluginManifest {
        plugin_id: "cairn-plugin-spanner".to_string(),
        binary_path: spanner_bin_path(),
        expected_sha256: None,
        engine: EngineId::CloudSpanner,
        requires_external_network: false,
    };

    let driver = SidecarDriver::spawn_and_connect(
        manifest,
        true,
        serde_json::json!({
            "projectId": "emu-p",
            "instanceId": "emu-i",
            "databaseId": "emu-d",
            "dialect": "google_sql",
            "readOnly": true,
            "staleReadSecs": 15,
            "emulatorHost": format!("http://127.0.0.1:{port}")
        }),
        SqlDialect::SpannerGoogleSql,
        Some(dir.path().to_path_buf()),
    )
    .await
    .unwrap();

    let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let health = driver.ping(&ctx).await.unwrap();
    assert!(health.ok);
    assert!(health.detail.unwrap().contains("rest-v1"));

    let rel = driver.relational().unwrap();
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    assert_eq!(schema.namespaces[0].tables.len(), 2);
    assert_eq!(
        schema.namespaces[0].tables[1].kind,
        "interleaved_table(parent=Singers)"
    );
    assert_eq!(
        schema.namespaces[0].tables[1].parent_table.as_deref(),
        Some("Singers")
    );
    assert_eq!(schema.namespaces[0].tables[1].foreign_keys.len(), 1);

    // Structured EXPLAIN PROFILE over REST v1
    let profile_plan = rel
        .explain_structured(&ctx, "SELECT SingerId FROM Singers", true)
        .await
        .unwrap();
    assert_eq!(profile_plan.engine, EngineId::CloudSpanner);
    assert!(profile_plan.analyzed);
    assert_eq!(profile_plan.execution_time_ms, Some(2.5));
    assert!(!profile_plan.root_nodes.is_empty());

    // Toggle to Read-Write and verify DDL routes to PATCH .../ddl (`updateDdl`)
    rel.set_read_only(false).await.unwrap();
    let rw_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
    let ddl_outcome = rel
        .execute_query(
            &rw_ctx,
            "CREATE TABLE Tracks (SingerId INT64, TrackId INT64) PRIMARY KEY (SingerId, TrackId)",
        )
        .await
        .unwrap();
    assert!(matches!(
        ddl_outcome,
        RelationalExecutionOutcome::Affected {
            rows_affected: 0,
            ..
        }
    ));
    rel.set_read_only(true).await.unwrap();

    // Prompt cancel on in-flight REST HTTP request shuts down socket immediately
    let cancel_ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
    let cancel_tok = cancel_ctx.cancel.clone();
    let driver_arc = Arc::new(driver);
    let driver_for_slow = Arc::clone(&driver_arc);
    let slow_task = tokio::spawn(async move {
        driver_for_slow
            .relational()
            .unwrap()
            .execute_query(&cancel_ctx, "SELECT /* SLOW_REST_QUERY */ 1")
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    cancel_tok.cancel();
    let cancelled = tokio::time::timeout(Duration::from_secs(2), slow_task)
        .await
        .expect("REST cancel must return promptly")
        .unwrap();
    assert!(matches!(cancelled, Err(CairnError::Cancelled)));

    let rel = driver_arc.relational().unwrap();

    let outcome = rel
        .execute_query(&ctx, "SELECT SingerId, FirstName, Active FROM Singers")
        .await
        .unwrap();
    let handle = match outcome {
        RelationalExecutionOutcome::ResultSet {
            handle, columns, ..
        } => {
            assert_eq!(columns.len(), 3);
            assert_eq!(handle.total_rows, 1);
            handle
        }
        RelationalExecutionOutcome::Affected { .. } => panic!("expected ResultSet"),
    };

    let bytes = handle.read_slice_ipc(0, 10).unwrap();
    let mut reader = StreamReader::try_new(Cursor::new(bytes), None).unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert_eq!(
        batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        9_007_199_254_740_993_i64
    );
    assert_eq!(
        batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0),
        "RestEmulatorUser"
    );
    assert!(batch
        .column(2)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap()
        .value(0));

    driver_arc.disconnect().await.unwrap();
    server_task.abort();

    let paths = recorded_paths.lock().unwrap();
    assert!(paths
        .iter()
        .any(|p| p.starts_with("POST /v1/projects/emu-p/")));
    assert!(paths
        .iter()
        .any(|p| p == "PATCH /v1/projects/emu-p/instances/emu-i/databases/emu-d/ddl"));
    assert!(paths.iter().any(|p| p.contains(":executeSql")));
    assert!(paths
        .iter()
        .any(|p| p.starts_with("DELETE /v1/projects/emu-p/")));
}
