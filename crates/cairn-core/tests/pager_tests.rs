use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use arrow_array::{Int64Array, RecordBatch, StringArray};
use arrow_ipc::reader::StreamReader;
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{sweep_orphan_spill_files, ArrowPageWriter, NdjsonPageWriter};
use tempfile::tempdir;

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

    // Out-of-bounds offset returns valid empty IPC stream with schema intact
    let empty_bytes = handle.read_slice_ipc(500, 10).unwrap();
    let empty_reader = StreamReader::try_new(Cursor::new(empty_bytes), None).unwrap();
    assert_eq!(empty_reader.schema().fields().len(), 2);
    let empty_batches: Vec<_> = empty_reader.collect();
    assert!(empty_batches.is_empty());

    // RAII Drop must remove the temporary spill file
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
