use std::io::Cursor;
use std::path::PathBuf;

use arrow_array::{Int64Array, StringArray};
use arrow_ipc::reader::StreamReader;
use cairn_core::{
    CairnError, DataSourceDriver, EngineId, EnvironmentTag, ExecutionContext,
    RelationalExecutionOutcome, SqlDialect,
};
use cairn_plugin_host::{
    compute_file_sha256, verify_plugin_manifest, PluginManifest, SidecarDriver,
};
use tempfile::tempdir;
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

    // 5. Introspect schema verifies Interleaved Tables parent-child relation
    let rel = driver.relational().unwrap();
    let schema = rel.introspect_schema(&ctx).await.unwrap();
    let tables = &schema.namespaces[0].tables;
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].name, "Singers");
    assert_eq!(tables[1].name, "Albums");
    assert!(tables[1].kind.contains("interleaved_table(parent=Singers)"));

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
