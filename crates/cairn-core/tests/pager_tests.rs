use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use arrow_array::{BinaryArray, BooleanArray, Float64Array, Int64Array, RecordBatch, StringArray};
use arrow_ipc::reader::StreamReader;
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{
    is_safe_windows_principal, needs_csv_formula_guard, parse_windows_whoami_sid, pid_spill_dir,
    sweep_orphan_spill_files, validate_windows_system_root, ArrowPageWriter, CairnError,
    ExportFormat, ExportOptions, NdjsonPageWriter, SqlDialect,
};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

#[test]
fn arrow_pager_spills_with_0600_slices_across_batches_and_cleans_up_on_drop() {
    let dir = tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("name", DataType::Utf8, false),
    ]));

    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();

    // Write 3 batches of 50 rows each (150 rows total)
    for batch_idx in 0..3 {
        let start = batch_idx * 50;
        let ids: Vec<i64> = (start..start + 50).map(i64::from).collect();
        let names: Vec<String> = ids.iter().map(|id| format!("row-{id}")).collect();
        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(Int64Array::from(ids)),
                Arc::new(StringArray::from(names)),
            ],
        )
        .unwrap();
        writer.write_batch(&batch).unwrap();
    }

    let handle = writer.finish().unwrap();
    let spill_path = handle.file_path.clone();
    assert!(spill_path.exists());
    assert!(
        spill_path.starts_with(pid_spill_dir(dir.path())),
        "Arrow spill file must reside inside per-PID subdirectory"
    );
    assert_eq!(handle.total_rows, 150);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&spill_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "Arrow spill file must be created with 0600");
    }

    // Request a slice crossing batch 0 -> batch 1 -> batch 2 (rows 45..105 = 60 rows)
    let ipc_bytes = handle.read_slice_ipc(45, 60).unwrap();
    let reader = StreamReader::try_new(Cursor::new(ipc_bytes), None).unwrap();
    let mut collected_ids = Vec::new();
    let mut collected_names = Vec::new();
    for batch_res in reader {
        let batch = batch_res.unwrap();
        let id_col = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let name_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for r in 0..batch.num_rows() {
            collected_ids.push(id_col.value(r));
            collected_names.push(name_col.value(r).to_string());
        }
    }

    assert_eq!(collected_ids.len(), 60);
    assert_eq!(collected_ids[0], 45);
    assert_eq!(collected_ids[59], 104);
    assert_eq!(collected_names[0], "row-45");
    assert_eq!(collected_names[59], "row-104");

    // Second backward slice reuses cached FileReader cleanly (rows 0..10)
    let first_bytes = handle.read_slice_ipc(0, 10).unwrap();
    let first_reader = StreamReader::try_new(Cursor::new(first_bytes), None).unwrap();
    let first_rows: usize = first_reader.map(|b| b.unwrap().num_rows()).sum();
    assert_eq!(first_rows, 10);

    // Out-of-bounds offset returns valid empty IPC stream with schema intact
    let empty_bytes = handle.read_slice_ipc(500, 10).unwrap();
    let empty_reader = StreamReader::try_new(Cursor::new(empty_bytes), None).unwrap();
    assert_eq!(empty_reader.schema().fields().len(), 2);
    let empty_batches: Vec<_> = empty_reader.collect();
    assert!(empty_batches.is_empty());

    // RAII Drop must close cached handle and remove the temporary spill file
    drop(handle);
    assert!(
        !spill_path.exists(),
        "Arrow spill file must be deleted on Drop"
    );
}

#[test]
fn ndjson_pager_supports_o1_seek_0600_and_drop_cleanup() {
    let dir = tempdir().unwrap();
    let mut writer = NdjsonPageWriter::create(dir.path()).unwrap();
    for i in 0..200 {
        writer
            .push_json_line(&format!(r#"{{"_id":{i},"label":"doc-{i}"}}"#))
            .unwrap();
    }

    let handle = writer.finish().unwrap();
    let data_path = handle.data_path.clone();
    let index_path = handle.index_path.clone();
    assert_eq!(handle.total_items, 200);
    assert!(data_path.exists());
    assert!(index_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let data_mode = std::fs::metadata(&data_path).unwrap().permissions().mode() & 0o777;
        let idx_mode = std::fs::metadata(&index_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(data_mode, 0o600);
        assert_eq!(idx_mode, 0o600);
    }

    let slice = handle.read_slice(125, 5).unwrap();
    assert_eq!(slice.len(), 5);
    assert_eq!(slice[0], r#"{"_id":125,"label":"doc-125"}"#);
    assert_eq!(slice[4], r#"{"_id":129,"label":"doc-129"}"#);

    let raw_bytes = handle.read_slice_bytes(125, 2).unwrap();
    let raw_text = String::from_utf8(raw_bytes).unwrap();
    assert_eq!(
        raw_text,
        "{\"_id\":125,\"label\":\"doc-125\"}\n{\"_id\":126,\"label\":\"doc-126\"}\n"
    );

    drop(handle);
    assert!(!data_path.exists());
    assert!(!index_path.exists());
}

#[test]
fn sweep_orphan_spill_files_removes_only_spill_extensions() {
    let dir = tempdir().unwrap();
    let arrow_file = dir.path().join("orphan.arrow");
    let ndjson_file = dir.path().join("orphan.ndjson");
    let idx_file = dir.path().join("orphan.idx");
    let keep_file = dir.path().join("keep.txt");

    std::fs::write(&arrow_file, b"x").unwrap();
    std::fs::write(&ndjson_file, b"x").unwrap();
    std::fs::write(&idx_file, b"x").unwrap();
    std::fs::write(&keep_file, b"keep").unwrap();

    let removed = sweep_orphan_spill_files(dir.path(), Duration::ZERO).unwrap();
    assert_eq!(removed, 3);
    assert!(!arrow_file.exists());
    assert!(!ndjson_file.exists());
    assert!(!idx_file.exists());
    assert!(keep_file.exists());
}

#[test]
fn sweep_preserves_live_pid_dir_and_cleans_dead_pid_dir() {
    let dir = tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(Int64Array::from(vec![1i64]))],
    )
    .unwrap();
    writer.write_batch(&batch).unwrap();
    let live_handle = writer.finish().unwrap();

    // Simulate a dead sibling PID directory (`i32::MAX - 1` is valid for Windows `tasklist`,
    // macOS `ps`, and Linux `/proc`, while not corresponding to a live OS process).
    let dead_pid_dir = dir.path().join("pid-2147483646");
    std::fs::create_dir_all(&dead_pid_dir).unwrap();
    let dead_arrow = dead_pid_dir.join("stale.arrow");
    std::fs::write(&dead_arrow, b"stale").unwrap();

    let removed = sweep_orphan_spill_files(dir.path(), Duration::ZERO).unwrap();
    assert_eq!(removed, 1);
    assert!(!dead_arrow.exists());
    assert!(!dead_pid_dir.exists());
    assert!(
        live_handle.file_path.exists(),
        "live process spill file must never be deleted by orphan sweep"
    );
}

#[cfg(unix)]
#[test]
fn ensure_spill_dir_rejects_symlinks() {
    use cairn_core::ensure_spill_dir;

    let dir = tempdir().unwrap();
    let real_target = dir.path().join("real");
    let link_path = dir.path().join("symlink_spill");
    std::fs::create_dir(&real_target).unwrap();
    std::os::unix::fs::symlink(&real_target, &link_path).unwrap();

    let err = ensure_spill_dir(&link_path).unwrap_err();
    assert_eq!(err.code(), "STORAGE");
}

#[test]
fn arrow_streaming_export_supports_csv_json_ndjson_sql_and_cancellation() {
    let dir = tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("note", DataType::Utf8, true),
        Field::new("active", DataType::Boolean, true),
        Field::new("raw", DataType::Binary, true),
    ]));

    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let b1 = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Int64Array::from(vec![1i64, 9_007_199_254_740_993i64])),
            Arc::new(StringArray::from(vec![
                Some("=SUM(A1:A2)"),
                Some(r"foo\' OR 1=1--"),
            ])),
            Arc::new(BooleanArray::from(vec![Some(true), Some(false)])),
            Arc::new(BinaryArray::from_opt_vec(vec![Some(b"\xca\xfe"), None])),
        ],
    )
    .unwrap();
    let b2 = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Int64Array::from(vec![3i64])),
            Arc::new(StringArray::from(vec![None::<&str>])),
            Arc::new(BooleanArray::from(vec![None])),
            Arc::new(BinaryArray::from_opt_vec(vec![Some(b"\x01\x02")])),
        ],
    )
    .unwrap();
    writer.write_batch(&b1).unwrap();
    writer.write_batch(&b2).unwrap();
    let handle = writer.finish().unwrap();

    let cancel = CancellationToken::new();

    // 1. CSV with formula injection guard
    let mut csv_buf = Vec::new();
    let csv_summary = handle
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions {
                csv_formula_guard: true,
                ..ExportOptions::default()
            },
            &mut csv_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(csv_summary.rows_exported, 3);
    assert_eq!(csv_summary.bytes_written, csv_buf.len() as u64);
    let csv_text = String::from_utf8(csv_buf).unwrap();
    assert!(csv_text.starts_with("id,note,active,raw\n"));
    assert!(csv_text.contains("'=SUM(A1:A2)"));
    assert!(csv_text.contains("0xcafe"));

    // 2. JSON array preserving BigInt > 2^53 as string and nulls
    let mut json_buf = Vec::new();
    let json_summary = handle
        .export_to_writer(
            ExportFormat::Json,
            &ExportOptions::default(),
            &mut json_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(json_summary.rows_exported, 3);
    let parsed_json: serde_json::Value = serde_json::from_slice(&json_buf).unwrap();
    let arr = parsed_json.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["id"], 1);
    assert_eq!(arr[1]["id"], "9007199254740993");
    assert_eq!(arr[2]["note"], serde_json::Value::Null);

    // 3. NDJSON
    let mut ndjson_buf = Vec::new();
    let ndjson_summary = handle
        .export_to_writer(
            ExportFormat::Ndjson,
            &ExportOptions::default(),
            &mut ndjson_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(ndjson_summary.rows_exported, 3);
    let ndjson_lines: Vec<&str> = std::str::from_utf8(&ndjson_buf).unwrap().lines().collect();
    assert_eq!(ndjson_lines.len(), 3);

    // 4. SQL INSERT with MySQL backticks & backslash escaping
    let mut sql_buf = Vec::new();
    let sql_summary = handle
        .export_to_writer(
            ExportFormat::Sql,
            &ExportOptions {
                table_name: Some("shop.ledger".to_string()),
                dialect: Some(SqlDialect::Mysql),
                csv_formula_guard: false,
            },
            &mut sql_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(sql_summary.rows_exported, 3);
    let sql_text = String::from_utf8(sql_buf).unwrap();
    assert!(
        sql_text.contains("INSERT INTO `shop`.`ledger` (`id`, `note`, `active`, `raw`) VALUES (")
    );
    assert!(sql_text.contains(r"'foo\\'' OR 1=1--'"));
    assert!(sql_text.contains("VALUES (3, NULL, NULL, '0x0102');"));

    // 5. Cancellation aborts immediately
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut cancel_buf = Vec::new();
    let err = handle
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions::default(),
            &mut cancel_buf,
            &cancelled,
        )
        .unwrap_err();
    assert!(matches!(err, CairnError::Cancelled));
}

#[test]
fn ndjson_streaming_export_supports_ndjson_json_csv_sql_and_cancel() {
    let dir = tempdir().unwrap();
    let mut writer = NdjsonPageWriter::create(dir.path()).unwrap();
    writer
        .push_json_line(r#"{"_id":"1","name":"Alice","age":30}"#)
        .unwrap();
    writer
        .push_json_line(r#"{"_id":"2","name":"Bob, Jr.","role":"admin"}"#)
        .unwrap();
    let handle = writer.finish().unwrap();
    let cancel = CancellationToken::new();

    let mut json_buf = Vec::new();
    let json_sum = handle
        .export_to_writer(
            ExportFormat::Json,
            &ExportOptions::default(),
            &mut json_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(json_sum.rows_exported, 2);
    let parsed: serde_json::Value = serde_json::from_slice(&json_buf).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 2);

    let mut csv_buf = Vec::new();
    let csv_sum = handle
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions::default(),
            &mut csv_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(csv_sum.rows_exported, 2);
    let csv_text = String::from_utf8(csv_buf).unwrap();
    assert!(csv_text.starts_with("_id,age,name,role\n"));
    assert!(csv_text.contains("\"Bob, Jr.\""));

    let mut ndjson_buf = Vec::new();
    let nd_sum = handle
        .export_to_writer(
            ExportFormat::Ndjson,
            &ExportOptions::default(),
            &mut ndjson_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(nd_sum.rows_exported, 2);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut out = Vec::new();
    let err = handle
        .export_to_writer(
            ExportFormat::Ndjson,
            &ExportOptions::default(),
            &mut out,
            &cancelled,
        )
        .unwrap_err();
    assert!(matches!(err, CairnError::Cancelled));
}

#[test]
fn ndjson_export_honors_csv_formula_guard_table_name_and_dialect() {
    let dir = tempdir().unwrap();
    let mut writer = NdjsonPageWriter::create(dir.path()).unwrap();
    writer
        .push_json_line(r#"{"_id":"1","note":"=CMD|' /C calc'!A0","path":"C:\\tmp"}"#)
        .unwrap();
    let handle = writer.finish().unwrap();
    let cancel = CancellationToken::new();

    let mut csv_buf = Vec::new();
    handle
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions {
                csv_formula_guard: true,
                ..ExportOptions::default()
            },
            &mut csv_buf,
            &cancel,
        )
        .unwrap();
    let csv_text = String::from_utf8(csv_buf).unwrap();
    assert!(
        csv_text.contains("'=CMD|' /C calc'!A0"),
        "CSV formula guard must prefix leading `=` in NDJSON export: {csv_text}"
    );

    let mut sql_buf = Vec::new();
    handle
        .export_to_writer(
            ExportFormat::Sql,
            &ExportOptions {
                table_name: Some("analytics.events".to_string()),
                dialect: Some(SqlDialect::Mysql),
                csv_formula_guard: false,
            },
            &mut sql_buf,
            &cancel,
        )
        .unwrap();
    let sql_text = String::from_utf8(sql_buf).unwrap();
    assert!(
        sql_text.starts_with("INSERT INTO `analytics`.`events` (`document`) VALUES ("),
        "{sql_text}"
    );
    assert!(
        sql_text.contains(r"\\"),
        "MySQL SQL export must escape backslashes: {sql_text}"
    );
}

#[test]
fn parses_windows_whoami_sid_safely() {
    assert_eq!(
        parse_windows_whoami_sid("\"DESKTOP-DEV\\alice\",\"S-1-5-21-100-200-300-1001\"\r\n"),
        Some("*S-1-5-21-100-200-300-1001".to_string())
    );
    assert_eq!(parse_windows_whoami_sid("not-a-sid"), None);
    assert_eq!(parse_windows_whoami_sid("\"u\",\"S-1-5-21;evil\""), None);
}

#[test]
fn compute_column_stats_computes_exact_metrics_and_handles_100k_high_cardinality_rows() {
    let dir = tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![
        Field::new("score", DataType::Float64, true),
        Field::new("label", DataType::Utf8, true),
        Field::new("flag", DataType::Boolean, true),
    ]));

    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Float64Array::from(vec![
                Some(10.0),
                Some(20.0),
                Some(30.0),
                None,
            ])),
            Arc::new(StringArray::from(vec![
                Some("alpha"),
                Some("alpha"),
                Some("beta-123"),
                None,
            ])),
            Arc::new(BooleanArray::from(vec![
                Some(true),
                Some(true),
                Some(false),
                None,
            ])),
        ],
    )
    .unwrap();
    writer.write_batch(&batch).unwrap();
    let handle = writer.finish().unwrap();
    let cancel = CancellationToken::new();

    // Numeric column
    let num_stats = handle.compute_column_stats(0, 5, &cancel).unwrap();
    assert_eq!(num_stats.column_name, "score");
    assert_eq!(num_stats.total_rows, 4);
    assert_eq!(num_stats.non_null_count, 3);
    assert_eq!(num_stats.null_count, 1);
    assert_eq!(num_stats.distinct_count, 3);
    assert!(num_stats.distinct_is_exact);
    assert_eq!(num_stats.min_value.as_deref(), Some("10"));
    assert_eq!(num_stats.max_value.as_deref(), Some("30"));
    assert!((num_stats.numeric_sum.unwrap() - 60.0).abs() < 1e-9);
    assert!((num_stats.numeric_mean.unwrap() - 20.0).abs() < 1e-9);
    assert!((num_stats.numeric_stddev.unwrap() - (200.0_f64 / 3.0).sqrt()).abs() < 1e-9);

    // String column
    let str_stats = handle.compute_column_stats(1, 5, &cancel).unwrap();
    assert_eq!(str_stats.distinct_count, 2);
    assert!(str_stats.distinct_is_exact);
    assert_eq!(str_stats.string_min_len, Some(5));
    assert_eq!(str_stats.string_max_len, Some(8));
    assert!((str_stats.string_avg_len.unwrap() - 6.0).abs() < 1e-9);
    assert_eq!(str_stats.top_values[0].value, "alpha");
    assert_eq!(str_stats.top_values[0].count, 2);

    // Boolean column
    let bool_stats = handle.compute_column_stats(2, 5, &cancel).unwrap();
    assert_eq!(bool_stats.true_count, Some(2));
    assert_eq!(bool_stats.false_count, Some(1));

    // Out-of-bounds & cancellation
    assert_eq!(
        handle
            .compute_column_stats(99, 5, &cancel)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        handle.compute_column_stats(0, 5, &cancelled),
        Err(CairnError::Cancelled)
    ));

    // 110,000-row high-cardinality spill (>100k unique strings + heavy hitter) stays bounded
    let hi_schema = Arc::new(Schema::new(vec![Field::new(
        "token",
        DataType::Utf8,
        false,
    )]));
    let mut hi_writer = ArrowPageWriter::create(dir.path(), Arc::clone(&hi_schema)).unwrap();
    let batch_size = 5_000usize;
    for chunk in 0..22 {
        let mut vals = Vec::with_capacity(batch_size);
        for i in 0..batch_size {
            let global = chunk * batch_size + i;
            if global % 50 == 0 {
                vals.push("hot-value".to_string());
            } else {
                vals.push(format!("uid-{global:07}"));
            }
        }
        let b = RecordBatch::try_new(
            Arc::clone(&hi_schema),
            vec![Arc::new(StringArray::from(vals))],
        )
        .unwrap();
        hi_writer.write_batch(&b).unwrap();
    }
    let hi_handle = hi_writer.finish().unwrap();
    let hi_stats = hi_handle.compute_column_stats(0, 5, &cancel).unwrap();
    assert_eq!(hi_stats.total_rows, 110_000);
    assert_eq!(hi_stats.non_null_count, 110_000);
    assert!(!hi_stats.distinct_is_exact);
    assert!(hi_stats.distinct_count <= hi_stats.non_null_count);
    assert_eq!(hi_stats.top_values[0].value, "hot-value");
    assert_eq!(hi_stats.top_values[0].count, 2_200);
}

#[test]
fn round4_c1_windows_principal_and_system_root_validation() {
    assert!(is_safe_windows_principal("*S-1-5-21-100-200-300-1001"));
    assert!(is_safe_windows_principal(r"CORP\alice.dev"));
    assert!(!is_safe_windows_principal(""));
    assert!(!is_safe_windows_principal("alice:(OI)(CI)F"));
    assert!(!is_safe_windows_principal("alice*"));
    assert!(!is_safe_windows_principal("alice\r\nevil"));
    assert!(!is_safe_windows_principal("alice\0bob"));
    assert!(!is_safe_windows_principal("*S-1-5-21;whoami"));

    assert!(validate_windows_system_root(r"C:\Windows").is_some());
    assert!(validate_windows_system_root(r"D:\WINNT").is_some());
    assert!(validate_windows_system_root(r"relative\Windows").is_none());
    assert!(validate_windows_system_root(r"\\attacker\share").is_none());
    assert!(validate_windows_system_root(r"C:\Windows\..\Evil").is_none());
    assert!(validate_windows_system_root("C:\\Windows\n").is_none());
}

#[test]
fn round4_m7_csv_formula_guard_defaults_true_and_neutralizes_whitespace_prefixed_triggers() {
    assert!(ExportOptions::default().csv_formula_guard);
    let from_json: ExportOptions = serde_json::from_str("{}").unwrap();
    assert!(from_json.csv_formula_guard);

    for dangerous in [
        "=SUM(A1:A2)",
        "+1+1",
        "-2+3",
        "@SUM(1,2)",
        "\t=CMD|' /C calc'!A0",
        "\r=1+1",
        "\n=1+1",
        "   =HYPERLINK(\"http://evil\")",
        "  +10",
    ] {
        assert!(
            needs_csv_formula_guard(dangerous),
            "expected formula guard for `{dangerous:?}`"
        );
    }
    for benign in ["", "hello", "12345", "  normal text", "alice@example.com"] {
        assert!(
            !needs_csv_formula_guard(benign),
            "did not expect formula guard for `{benign:?}`"
        );
    }

    let dir = tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![Field::new("cell", DataType::Utf8, false)]));
    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(StringArray::from(vec![
            "  =SUM(A1:A2)",
            "\n=CMD|' /C calc'!A0",
            "safe",
        ]))],
    )
    .unwrap();
    writer.write_batch(&batch).unwrap();
    let handle = writer.finish().unwrap();

    let mut csv_buf = Vec::new();
    handle
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions::default(),
            &mut csv_buf,
            &CancellationToken::new(),
        )
        .unwrap();
    let csv = String::from_utf8(csv_buf).unwrap();
    assert!(csv.contains("'  =SUM(A1:A2)"), "{csv}");
    assert!(csv.contains("\"'\n=CMD|' /C calc'!A0\""), "{csv}");
    assert!(csv.contains("\nsafe\n"), "{csv}");
}

#[test]
fn round5_streaming_json_preserves_column_order_tsql_bools_and_ndjson_cached_reads() {
    let dir = tempdir().unwrap();
    // Deliberately non-alphabetical column names to verify direct streaming preserves schema order
    let schema = Arc::new(Schema::new(vec![
        Field::new("z_id", DataType::Int64, false),
        Field::new("a_flag", DataType::Boolean, false),
        Field::new("m_label", DataType::Utf8, true),
    ]));
    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Int64Array::from(vec![1i64, 9_007_199_254_740_993i64])),
            Arc::new(BooleanArray::from(vec![true, false])),
            Arc::new(StringArray::from(vec![Some("hi"), None])),
        ],
    )
    .unwrap();
    writer.write_batch(&batch).unwrap();
    let handle = writer.finish().unwrap();
    let cancel = CancellationToken::new();

    let mut json_buf = Vec::new();
    handle
        .export_to_writer(
            ExportFormat::Ndjson,
            &ExportOptions::default(),
            &mut json_buf,
            &cancel,
        )
        .unwrap();
    let ndjson = String::from_utf8(json_buf).unwrap();
    let lines: Vec<&str> = ndjson.lines().collect();
    assert_eq!(lines[0], r#"{"z_id":1,"a_flag":true,"m_label":"hi"}"#);
    assert_eq!(
        lines[1],
        r#"{"z_id":"9007199254740993","a_flag":false,"m_label":null}"#
    );

    // T-SQL SQL export emits 1 / 0 for boolean columns
    let mut tsql_buf = Vec::new();
    handle
        .export_to_writer(
            ExportFormat::Sql,
            &ExportOptions {
                table_name: Some("dbo.items".to_string()),
                dialect: Some(SqlDialect::TSql),
                csv_formula_guard: true,
            },
            &mut tsql_buf,
            &cancel,
        )
        .unwrap();
    let tsql = String::from_utf8(tsql_buf).unwrap();
    assert!(tsql.contains("VALUES (1, 1, 'hi');"), "{tsql}");
    assert!(
        tsql.contains("VALUES (9007199254740993, 0, NULL);"),
        "{tsql}"
    );

    // NdjsonPageHandle cached readers serve multiple forward/backward seeks and clean up on drop
    let mut nw = NdjsonPageWriter::create(dir.path()).unwrap();
    for i in 0..20 {
        nw.push_json_line(&format!(r#"{{"i":{i}}}"#)).unwrap();
    }
    let nh = nw.finish().unwrap();
    let dp = nh.data_path.clone();
    let ip = nh.index_path.clone();
    assert_eq!(
        nh.read_slice(10, 2).unwrap(),
        vec![r#"{"i":10}"#, r#"{"i":11}"#]
    );
    assert_eq!(
        nh.read_slice(0, 2).unwrap(),
        vec![r#"{"i":0}"#, r#"{"i":1}"#]
    );
    assert_eq!(
        String::from_utf8(nh.read_slice_bytes(5, 1).unwrap()).unwrap(),
        "{\"i\":5}\n"
    );
    drop(nh);
    assert!(!dp.exists());
    assert!(!ip.exists());
}

#[test]
fn pager_evict_cache_reparse_helper_cloud_token_cache_and_core_serde_shapes() {
    use cairn_core::cloud_auth::MAX_CACHED_CLOUD_TOKENS;
    use cairn_core::{
        diff_table_schemas, is_symlink_or_reparse_point, CloudTokenCache, ColumnMeta, SecretString,
        TableInfoSummary, TableMeta,
    };

    let dir = tempdir().unwrap();

    // 1. Regular file & directory are NOT flagged by is_symlink_or_reparse_point
    let regular_file = dir.path().join("regular.txt");
    std::fs::write(&regular_file, b"ok").unwrap();
    let file_meta = std::fs::symlink_metadata(&regular_file).unwrap();
    let dir_meta = std::fs::symlink_metadata(dir.path()).unwrap();
    assert!(!is_symlink_or_reparse_point(&file_meta));
    assert!(!is_symlink_or_reparse_point(&dir_meta));

    #[cfg(unix)]
    {
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&regular_file, &link).unwrap();
        let link_meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(is_symlink_or_reparse_point(&link_meta));
    }

    // 2. ArrowPageHandle::evict_cache and NdjsonPageHandle::evict_cache reopen transparently
    let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
    let mut writer = ArrowPageWriter::create(dir.path(), Arc::clone(&schema)).unwrap();
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(Int64Array::from(vec![10, 20, 30]))],
    )
    .unwrap();
    writer.write_batch(&batch).unwrap();
    let handle = writer.finish().unwrap();
    let slice1 = handle.read_slice_ipc(0, 2).unwrap();
    handle.evict_cache();
    let slice2 = handle.read_slice_ipc(1, 2).unwrap();
    assert!(!slice1.is_empty());
    assert!(!slice2.is_empty());

    let mut nw = NdjsonPageWriter::create(dir.path()).unwrap();
    nw.push_json_line(r#"{"k":1}"#).unwrap();
    nw.push_json_line(r#"{"k":2}"#).unwrap();
    let nh = nw.finish().unwrap();
    assert_eq!(nh.read_slice(0, 1).unwrap(), vec![r#"{"k":1}"#]);
    nh.evict_cache();
    assert_eq!(nh.read_slice(1, 1).unwrap(), vec![r#"{"k":2}"#]);

    // 3. CloudTokenCache prunes expired entries and enforces MAX_CACHED_CLOUD_TOKENS cap
    let cache = CloudTokenCache::with_refresh_margin_secs(60);
    cache.insert_at("expired-1", SecretString::new("tok-old"), 1050, 1000);
    assert!(cache.get_valid_at("expired-1", 1000).is_none());
    cache.insert_at("fresh-1", SecretString::new("tok-new"), 5000, 1000);
    assert_eq!(cache.len(), 1);
    for i in 0..(MAX_CACHED_CLOUD_TOKENS + 20) {
        cache.insert_at(
            format!("k-{i}"),
            SecretString::new(format!("secret-{i}")),
            5000 + i as u64,
            1000,
        );
    }
    assert!(cache.len() <= MAX_CACHED_CLOUD_TOKENS);

    // 4. TableInfoSummary and SchemaDiffResult exact camelCase serde JSON contracts
    let info = TableInfoSummary {
        table_name: "users".to_string(),
        namespace: Some("public".to_string()),
        table_type: "table".to_string(),
        exact_row_count: Some(42),
        data_size_bytes: Some(8192),
        index_size_bytes: Some(4096),
        total_size_bytes: Some(12288),
        engine_name: Some("InnoDB".to_string()),
        collation: Some("utf8mb4_0900_ai_ci".to_string()),
        comment: None,
        parent_table: None,
        ddl: Some("CREATE TABLE users (id INT);".to_string()),
    };
    let info_json = serde_json::to_value(&info).unwrap();
    assert_eq!(info_json["tableName"], "users");
    assert_eq!(info_json["tableType"], "table");
    assert_eq!(info_json["exactRowCount"], 42);
    assert_eq!(info_json["engineName"], "InnoDB");
    assert!(info_json.get("rowCount").is_none());

    let t1 = TableMeta {
        name: "users".to_string(),
        kind: "table".to_string(),
        columns: vec![ColumnMeta {
            name: "id".to_string(),
            data_type: "BIGINT".to_string(),
            nullable: false,
            is_primary_key: true,
            default_expr: None,
        }],
        indexes: vec![],
        foreign_keys: vec![],
        parent_table: None,
    };
    let diff = diff_table_schemas(&t1, &t1, SqlDialect::Postgres).unwrap();
    let diff_json = serde_json::to_value(&diff).unwrap();
    assert_eq!(diff_json["sourceTable"], "users");
    assert_eq!(diff_json["targetTable"], "users");
    assert_eq!(diff_json["isIdentical"], true);
    assert!(diff_json["migrationSql"].is_string());
    assert!(diff_json["columnDiffs"].is_array());
    assert!(diff_json["indexDiffs"].is_array());
    assert!(diff_json["foreignKeyDiffs"].is_array());
    assert!(diff_json["warnings"].is_array());
}

#[tokio::test]
async fn progressive_arrow_handle_serves_segment0_widens_exports_stats_and_unlinks_on_drop() {
    use cairn_core::ProgressiveArrowHandle;
    use std::time::{Duration, Instant};

    let dir = tempdir().unwrap();
    let cancel = CancellationToken::new();

    // Segment 0: Int64 column (500 rows)
    let schema0 = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("mixed", DataType::Int64, true),
    ]));
    let mut w0 = ArrowPageWriter::create(dir.path(), Arc::clone(&schema0)).unwrap();
    let b0 = RecordBatch::try_new(
        Arc::clone(&schema0),
        vec![
            Arc::new(Int64Array::from((0..500i64).collect::<Vec<_>>())),
            Arc::new(Int64Array::from((1000..1500i64).collect::<Vec<_>>())),
        ],
    )
    .unwrap();
    w0.write_batch(&b0).unwrap();
    let seg0 = w0.finish().unwrap();
    let seg0_path = seg0.file_path.clone();

    let prog =
        ProgressiveArrowHandle::from_first_segment(seg0, cancel.clone(), Instant::now(), false);
    assert!(prog.status().is_streaming);
    assert_eq!(prog.total_rows(), 500);

    // Page 0 is readable IMMEDIATELY while streaming is still in progress.
    let page0_bytes = prog.read_slice_ipc(0, 200).unwrap();
    let reader0 =
        arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(page0_bytes), None).unwrap();
    let rows0: usize = reader0.map(|r| r.unwrap().num_rows()).sum();
    assert_eq!(rows0, 200);

    // Full export and full-column stats reject cleanly until streaming finishes.
    let mut dummy_buf = Vec::new();
    assert_eq!(
        prog.export_to_writer(
            ExportFormat::Csv,
            &ExportOptions::default(),
            &mut dummy_buf,
            &cancel
        )
        .unwrap_err()
        .code(),
        "INVALID_INPUT"
    );
    assert_eq!(
        prog.compute_column_stats(0, 5, &cancel).unwrap_err().code(),
        "INVALID_INPUT"
    );

    // Segment 1: column `mixed` widens to Utf8 (500 more rows -> 1000 total)
    let schema1 = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("mixed", DataType::Utf8, true),
    ]));
    let mut w1 = ArrowPageWriter::create(dir.path(), Arc::clone(&schema1)).unwrap();
    let b1 = RecordBatch::try_new(
        Arc::clone(&schema1),
        vec![
            Arc::new(Int64Array::from((500..1000i64).collect::<Vec<_>>())),
            Arc::new(StringArray::from(
                (500..1000).map(|i| format!("txt-{i}")).collect::<Vec<_>>(),
            )),
        ],
    )
    .unwrap();
    w1.write_batch(&b1).unwrap();
    let seg1 = w1.finish().unwrap();
    let seg1_path = seg1.file_path.clone();

    let updated_total = prog.push_segment(seg1).unwrap();
    assert_eq!(updated_total, 1000);
    assert_eq!(prog.schema().field(1).data_type(), &DataType::Utf8);

    // Cross-segment read [450..550) seamlessly widens Segment 0's Int64 into Utf8.
    let cross_bytes = prog.read_slice_ipc(450, 100).unwrap();
    let cross_reader =
        arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(cross_bytes), None).unwrap();
    let cross_batches: Vec<RecordBatch> = cross_reader.map(|r| r.unwrap()).collect();
    let cross_rows: usize = cross_batches.iter().map(RecordBatch::num_rows).sum();
    assert_eq!(cross_rows, 100);
    let first_str = cross_batches[0]
        .column(1)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(first_str.value(0), "1450");

    // Mark complete and verify export + column stats across all segments.
    prog.mark_complete(12);
    assert!(prog.wait_stopped(Duration::from_millis(50)).await);
    assert!(!prog.status().is_streaming);

    let mut csv_buf = Vec::new();
    let summary = prog
        .export_to_writer(
            ExportFormat::Csv,
            &ExportOptions::default(),
            &mut csv_buf,
            &cancel,
        )
        .unwrap();
    assert_eq!(summary.rows_exported, 1000);
    let csv_text = String::from_utf8(csv_buf).unwrap();
    assert!(csv_text.contains("0,1000\n"));
    assert!(csv_text.contains("999,txt-999\n"));

    let stats = prog.compute_column_stats(1, 5, &cancel).unwrap();
    assert_eq!(stats.total_rows, 1000);
    assert_eq!(stats.non_null_count, 1000);
    assert_eq!(stats.distinct_count, 1000);

    // Cache eviction and deterministic RAII file unlink on drop.
    prog.evict_cache();
    assert!(!prog.read_slice_ipc(990, 10).unwrap().is_empty());
    assert!(seg0_path.exists());
    assert!(seg1_path.exists());
    drop(prog);
    assert!(
        !seg0_path.exists(),
        "segment 0 spill file must unlink on drop"
    );
    assert!(
        !seg1_path.exists(),
        "segment 1 spill file must unlink on drop"
    );
}
