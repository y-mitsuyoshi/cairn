//! Reproducible release-mode benchmark harness for `cairn` SQL drivers,
//! Apache Arrow IPC spill pager, NDJSON document pager, streaming exports,
//! multi-tab eviction, wide/BLOB stress tests, SQL lexer, schema diff, and
//! same-machine naive in-memory materialization baselines.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cairn_core::{
    diff_schemas, split_statements, ColumnMeta, DataSourceDriver, EngineId, EnvironmentTag,
    ExecutionContext, ExportFormat, ExportOptions, ForeignKeyMeta, IndexMeta, NdjsonPageWriter,
    ProgressiveExecutionOutcome, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaDiffOptions, SchemaNamespace, SecretString, SqlDialect, StatementKind, TableMeta,
};
use cairn_drivers_sql::{PostgresConnectOptions, PostgresDriver, SqliteDriver, TlsConfig};
use rusqlite::Connection;
use tokio_postgres::NoTls;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct CountingSink {
    bytes: u64,
}

impl Write for CountingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn read_proc_status_kb(key: &str) -> u64 {
    let Ok(content) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(val) = rest.split_whitespace().next() {
                if let Ok(kb) = val.parse::<u64>() {
                    return kb;
                }
            }
        }
    }
    0
}

fn rss_mib() -> f64 {
    read_proc_status_kb("VmRSS:") as f64 / 1024.0
}

fn hwm_mib() -> f64 {
    read_proc_status_kb("VmHWM:") as f64 / 1024.0
}

fn setup_sqlite_db(db_path: &Path, rows: usize) -> Result<(), Box<dyn std::error::Error>> {
    if db_path.exists() {
        fs::remove_file(db_path)?;
    }
    let t0 = Instant::now();
    let mut conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF;
         PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;
         CREATE TABLE orders (
             id INTEGER PRIMARY KEY,
             customer_id INTEGER NOT NULL,
             status TEXT NOT NULL,
             region TEXT NOT NULL,
             amount REAL NOT NULL,
             discount REAL NOT NULL,
             created_at TEXT NOT NULL,
             notes TEXT NOT NULL
         );",
    )?;
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO orders (id, customer_id, status, region, amount, discount, created_at, notes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        let statuses = ["paid", "shipped", "delivered", "pending", "refunded"];
        let regions = ["ap-northeast-1", "us-east-1", "eu-west-1", "ap-southeast-1"];
        for i in 1..=rows {
            let status = statuses[i % statuses.len()];
            let region = regions[i % regions.len()];
            let amount = ((i % 9_999) as f64) * 1.25 + 10.0;
            let discount = ((i % 15) as f64) * 0.5;
            let created = format!(
                "2026-{:02}-{:02}T{:02}:15:00Z",
                (i % 12) + 1,
                (i % 28) + 1,
                i % 24
            );
            let notes = format!("order-note-batch-{:04}-item-{i}", i % 1000);
            stmt.execute(rusqlite::params![
                i as i64,
                ((i % 50_000) + 1) as i64,
                status,
                region,
                amount,
                discount,
                created,
                notes
            ])?;
        }
    }
    tx.commit()?;
    let db_size = fs::metadata(db_path)?.len() as f64 / (1024.0 * 1024.0);
    println!(
        "SETUP_SQLITE rows={rows} db_size_mib={db_size:.2} elapsed_ms={:.1}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn bench_sqlite_cairn(
    db_path: &Path,
    dump_page_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t_query = Instant::now();
        let outcome = driver.execute_query(&ctx, "SELECT * FROM orders").await?;
        let query_ms = t_query.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
            RelationalExecutionOutcome::Affected { .. } => return Err("expected ResultSet".into()),
        };

        let total_rows = handle.total_rows;
        let spill_size_mib = fs::metadata(&handle.file_path)?.len() as f64 / (1024.0 * 1024.0);
        let rss_after_spill = rss_mib();
        let hwm_after_spill = hwm_mib();

        let t_p0 = Instant::now();
        let page0 = handle.read_slice_ipc(0, 200)?;
        let p0_ms = t_p0.elapsed().as_secs_f64() * 1000.0;
        if let Some(path) = dump_page_path {
            fs::write(path, &page0)?;
        }

        let mid_off = total_rows / 2;
        let t_mid = Instant::now();
        let _pmid = handle.read_slice_ipc(mid_off, 200)?;
        let mid_ms = t_mid.elapsed().as_secs_f64() * 1000.0;

        let last_off = total_rows.saturating_sub(200);
        let t_last = Instant::now();
        let _plast = handle.read_slice_ipc(last_off, 200)?;
        let last_ms = t_last.elapsed().as_secs_f64() * 1000.0;

        let max_pages = (total_rows / 200).max(1);
        let mut seek_samples = Vec::with_capacity(100);
        for k in 0..100u64 {
            let off = ((k * 9_973) % max_pages) * 200;
            let ts = Instant::now();
            let _ = handle.read_slice_ipc(off, 200)?;
            seek_samples.push(ts.elapsed().as_secs_f64() * 1000.0);
        }
        seek_samples.sort_by(f64::total_cmp);
        let avg_seek = seek_samples.iter().sum::<f64>() / seek_samples.len() as f64;
        let p50_seek = seek_samples[50];
        let p95_seek = seek_samples[95];

        let rss_after_seeks = rss_mib();
        let hwm_peak = hwm_mib();

        handle.evict_cache();
        let spill_path = handle.file_path.clone();
        drop(handle);
        let unlinked = !spill_path.exists();
        let rss_after_drop = rss_mib();

        println!(
            "SQLITE_CAIRN rows={total_rows} query_spill_ms={query_ms:.1} spill_file_mib={spill_size_mib:.2} page0_bytes={} p0_ms={p0_ms:.3} mid_ms={mid_ms:.3} last_ms={last_ms:.3} seek100_avg_ms={avg_seek:.3} seek100_p50_ms={p50_seek:.3} seek100_p95_ms={p95_seek:.3} rss_start_mib={rss_start:.2} rss_after_spill_mib={rss_after_spill:.2} rss_after_seeks_mib={rss_after_seeks:.2} rss_after_drop_mib={rss_after_drop:.2} hwm_after_spill_mib={hwm_after_spill:.2} hwm_peak_mib={hwm_peak:.2} spill_unlinked={unlinked}",
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_sqlite_progressive_db(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t0 = Instant::now();
        let outcome = driver
            .execute_query_progressive(&ctx, "SELECT * FROM orders")
            .await?;
        let meta_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            ProgressiveExecutionOutcome::Streaming { handle, .. } => handle,
            ProgressiveExecutionOutcome::Complete(_) => {
                return Err("expected ProgressiveExecutionOutcome::Streaming for large table".into());
            }
        };

        let page0 = handle.read_slice_ipc(0, 200)?;
        let ttfr_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let rows_at_ttfr = handle.total_rows();
        let rss_at_ttfr = rss_mib();

        let completed = handle.wait_stopped(Duration::from_secs(120)).await;
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let total_rows = handle.total_rows();

        let t_tail = Instant::now();
        let _tail = handle.read_slice_ipc(total_rows.saturating_sub(200), 200)?;
        let tail_ms = t_tail.elapsed().as_secs_f64() * 1000.0;

        let hwm_peak = hwm_mib();
        let rss_after = rss_mib();
        drop(handle);
        let pid_dir = cairn_core::pid_spill_dir(spill_dir.path());
        let leaked = if pid_dir.exists() {
            fs::read_dir(&pid_dir)?
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("arrow"))
                .count()
        } else {
            0
        };

        println!(
            "SQLITE_PROGRESSIVE_DB rows={total_rows} completed={completed} meta_ms={meta_ms:.2} ttfr_page0_ms={ttfr_ms:.2} rows_at_ttfr={rows_at_ttfr} page0_bytes={} full_spill_ms={full_ms:.1} tail_seek_ms={tail_ms:.3} rss_start_mib={rss_start:.2} rss_at_ttfr_mib={rss_at_ttfr:.2} rss_after_mib={rss_after:.2} hwm_peak_mib={hwm_peak:.2} leaked_files={leaked}",
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_sqlite_progressive_cte(rows: usize) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_in_memory(true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
        let sql = format!(
            "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < {rows}) \
             SELECT x AS id, (x % 50000) + 1 AS customer_id, 'paid' AS status, \
                    'ap-northeast-1' AS region, (x % 9999) * 1.25 AS amount, \
                    'note-' || (x % 1000) AS note FROM cnt"
        );

        let t0 = Instant::now();
        let outcome = driver.execute_query_progressive(&ctx, &sql).await?;
        let meta_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            ProgressiveExecutionOutcome::Streaming { handle, .. } => handle,
            ProgressiveExecutionOutcome::Complete(_) => {
                return Err("expected ProgressiveExecutionOutcome::Streaming".into());
            }
        };

        let page0 = handle.read_slice_ipc(0, 200)?;
        let ttfr_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let rows_at_ttfr = handle.total_rows();
        let rss_at_ttfr = rss_mib();

        let completed = handle.wait_stopped(Duration::from_secs(300)).await;
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let total_rows = handle.total_rows();

        let t_mid = Instant::now();
        let _mid = handle.read_slice_ipc(total_rows / 2, 200)?;
        let mid_ms = t_mid.elapsed().as_secs_f64() * 1000.0;

        let t_tail = Instant::now();
        let _tail = handle.read_slice_ipc(total_rows.saturating_sub(200), 200)?;
        let tail_ms = t_tail.elapsed().as_secs_f64() * 1000.0;

        let hwm_peak = hwm_mib();
        let rss_after = rss_mib();
        drop(handle);
        let pid_dir = cairn_core::pid_spill_dir(spill_dir.path());
        let leaked = if pid_dir.exists() {
            fs::read_dir(&pid_dir)?
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("arrow"))
                .count()
        } else {
            0
        };

        println!(
            "SQLITE_PROGRESSIVE_CTE rows={total_rows} completed={completed} meta_ms={meta_ms:.2} ttfr_page0_ms={ttfr_ms:.2} rows_at_ttfr={rows_at_ttfr} page0_bytes={} full_spill_ms={full_ms:.1} mid_seek_ms={mid_ms:.3} tail_seek_ms={tail_ms:.3} rss_start_mib={rss_start:.2} rss_at_ttfr_mib={rss_at_ttfr:.2} rss_after_mib={rss_after:.2} hwm_peak_mib={hwm_peak:.2} leaked_files={leaked}",
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_postgres_progressive_table(
    host: &str,
    port: u16,
    user: &str,
    pass: &str,
    db: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let opts = PostgresConnectOptions {
            engine: EngineId::Postgres,
            host: host.to_string(),
            port,
            database: db.to_string(),
            username: user.to_string(),
            password: Some(SecretString::new(pass)),
            read_only: true,
            tls: TlsConfig::default(),
            spill_dir: Some(spill_dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(10)),
        };
        let driver = PostgresDriver::connect(opts, None).await?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t0 = Instant::now();
        let outcome = driver
            .execute_query_progressive(&ctx, "SELECT * FROM bench_orders")
            .await?;
        let meta_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            ProgressiveExecutionOutcome::Streaming { handle, .. } => handle,
            ProgressiveExecutionOutcome::Complete(_) => {
                return Err("expected ProgressiveExecutionOutcome::Streaming".into());
            }
        };

        let page0 = handle.read_slice_ipc(0, 200)?;
        let ttfr_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let rows_at_ttfr = handle.total_rows();
        let rss_at_ttfr = rss_mib();

        let completed = handle.wait_stopped(Duration::from_secs(300)).await;
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let total_rows = handle.total_rows();
        let status = handle.status();

        let t_tail = Instant::now();
        let _tail = handle.read_slice_ipc(total_rows.saturating_sub(200), 200)?;
        let tail_ms = t_tail.elapsed().as_secs_f64() * 1000.0;

        let hwm_peak = hwm_mib();
        let rss_after = rss_mib();
        drop(handle);
        let _ = driver.disconnect().await;

        println!(
            "POSTGRES_PROGRESSIVE_TABLE rows={total_rows} completed={completed} err={:?} meta_ms={meta_ms:.2} ttfr_page0_ms={ttfr_ms:.2} rows_at_ttfr={rows_at_ttfr} page0_bytes={} full_spill_ms={full_ms:.1} tail_seek_ms={tail_ms:.3} rss_start_mib={rss_start:.2} rss_at_ttfr_mib={rss_at_ttfr:.2} rss_after_mib={rss_after:.2} hwm_peak_mib={hwm_peak:.2}",
            status.error,
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_postgres_progressive(
    host: &str,
    port: u16,
    user: &str,
    pass: &str,
    db: &str,
    rows: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let opts = PostgresConnectOptions {
            engine: EngineId::Postgres,
            host: host.to_string(),
            port,
            database: db.to_string(),
            username: user.to_string(),
            password: Some(SecretString::new(pass)),
            read_only: true,
            tls: TlsConfig::default(),
            spill_dir: Some(spill_dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(10)),
        };
        let driver = PostgresDriver::connect(opts, None).await?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
        let sql = format!(
            "SELECT g::bigint AS id, ((g % 50000) + 1)::bigint AS customer_id, \
                    'paid'::text AS status, 'ap-northeast-1'::text AS region, \
                    ((g % 9999) * 1.25)::double precision AS amount, \
                    ('note-' || (g % 1000))::text AS note \
             FROM generate_series(1, {rows}) AS g"
        );

        let t0 = Instant::now();
        let outcome = driver.execute_query_progressive(&ctx, &sql).await?;
        let meta_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            ProgressiveExecutionOutcome::Streaming { handle, .. } => handle,
            ProgressiveExecutionOutcome::Complete(_) => {
                return Err("expected ProgressiveExecutionOutcome::Streaming".into());
            }
        };

        let page0 = handle.read_slice_ipc(0, 200)?;
        let ttfr_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let rows_at_ttfr = handle.total_rows();
        let rss_at_ttfr = rss_mib();

        let completed = handle.wait_stopped(Duration::from_secs(300)).await;
        let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let total_rows = handle.total_rows();

        let t_tail = Instant::now();
        let _tail = handle.read_slice_ipc(total_rows.saturating_sub(200), 200)?;
        let tail_ms = t_tail.elapsed().as_secs_f64() * 1000.0;

        let hwm_peak = hwm_mib();
        let rss_after = rss_mib();
        drop(handle);
        let _ = driver.disconnect().await;

        println!(
            "POSTGRES_PROGRESSIVE rows={total_rows} completed={completed} meta_ms={meta_ms:.2} ttfr_page0_ms={ttfr_ms:.2} rows_at_ttfr={rows_at_ttfr} page0_bytes={} full_spill_ms={full_ms:.1} tail_seek_ms={tail_ms:.3} rss_start_mib={rss_start:.2} rss_at_ttfr_mib={rss_at_ttfr:.2} rss_after_mib={rss_after:.2} hwm_peak_mib={hwm_peak:.2}",
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_sqlite_naive(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rss_start = rss_mib();
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let t0 = Instant::now();
    let mut stmt = conn.prepare("SELECT * FROM orders")?;
    let mut rows_out: Vec<[String; 8]> = Vec::new();
    let mut iter = stmt.query([])?;
    while let Some(row) = iter.next()? {
        rows_out.push([
            row.get::<_, i64>(0)?.to_string(),
            row.get::<_, i64>(1)?.to_string(),
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, f64>(4)?.to_string(),
            row.get::<_, f64>(5)?.to_string(),
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
        ]);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let rss_loaded = rss_mib();
    let hwm_peak = hwm_mib();
    let count = rows_out.len();
    std::hint::black_box(&rows_out);
    drop(rows_out);
    println!(
        "SQLITE_NAIVE rows={count} load_ms={elapsed_ms:.1} rss_start_mib={rss_start:.2} rss_loaded_mib={rss_loaded:.2} hwm_peak_mib={hwm_peak:.2}"
    );
    Ok(())
}

fn setup_wide_db(db_path: &Path, rows: usize) -> Result<(), Box<dyn std::error::Error>> {
    if db_path.exists() {
        fs::remove_file(db_path)?;
    }
    let t0 = Instant::now();
    let mut conn = Connection::open(db_path)?;
    let mut col_defs = vec!["id INTEGER PRIMARY KEY".to_string()];
    let mut col_names = vec!["id".to_string()];
    let mut placeholders = vec!["?1".to_string()];
    for c in 1..50usize {
        let name = format!("c{c:02}");
        let ty = match c % 3 {
            0 => "INTEGER NOT NULL",
            1 => "REAL NOT NULL",
            _ => "TEXT NOT NULL",
        };
        col_defs.push(format!("{name} {ty}"));
        col_names.push(name);
        placeholders.push(format!("?{}", c + 1));
    }
    let create_sql = format!(
        "PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; CREATE TABLE wide_metrics ({});",
        col_defs.join(", ")
    );
    conn.execute_batch(&create_sql)?;
    let insert_sql = format!(
        "INSERT INTO wide_metrics ({}) VALUES ({})",
        col_names.join(", "),
        placeholders.join(", ")
    );
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(&insert_sql)?;
        for i in 1..=rows {
            let mut vals: Vec<rusqlite::types::Value> = Vec::with_capacity(50);
            vals.push(rusqlite::types::Value::Integer(i as i64));
            for c in 1..50usize {
                match c % 3 {
                    0 => vals.push(rusqlite::types::Value::Integer((i * c) as i64 % 1_000_000)),
                    1 => vals.push(rusqlite::types::Value::Real(
                        ((i + c) % 10_000) as f64 * 0.37,
                    )),
                    _ => vals.push(rusqlite::types::Value::Text(format!(
                        "metric-{c:02}-row-{:05}",
                        i % 10_000
                    ))),
                }
            }
            stmt.execute(rusqlite::params_from_iter(vals))?;
        }
    }
    tx.commit()?;
    let db_size = fs::metadata(db_path)?.len() as f64 / (1024.0 * 1024.0);
    println!(
        "SETUP_WIDE rows={rows} cols=50 db_size_mib={db_size:.2} elapsed_ms={:.1}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn bench_wide_cairn(
    db_path: &Path,
    dump_page_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t0 = Instant::now();
        let outcome = driver.execute_query(&ctx, "SELECT * FROM wide_metrics").await?;
        let query_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
            RelationalExecutionOutcome::Affected { .. } => return Err("expected ResultSet".into()),
        };

        let spill_mib = fs::metadata(&handle.file_path)?.len() as f64 / (1024.0 * 1024.0);
        let page0 = handle.read_slice_ipc(0, 200)?;
        if let Some(path) = dump_page_path {
            fs::write(path, &page0)?;
        }

        let max_pages = (handle.total_rows / 200).max(1);
        let mut seeks = Vec::with_capacity(50);
        for k in 0..50u64 {
            let off = ((k * 313) % max_pages) * 200;
            let ts = Instant::now();
            let _ = handle.read_slice_ipc(off, 200)?;
            seeks.push(ts.elapsed().as_secs_f64() * 1000.0);
        }
        seeks.sort_by(f64::total_cmp);
        let p50 = seeks[25];
        let p95 = seeks[47];
        let hwm_peak = hwm_mib();
        let rows = handle.total_rows;
        drop(handle);

        println!(
            "WIDE_CAIRN rows={rows} cols=50 query_spill_ms={query_ms:.1} spill_file_mib={spill_mib:.2} page0_bytes={} seek50_p50_ms={p50:.3} seek50_p95_ms={p95:.3} rss_start_mib={rss_start:.2} hwm_peak_mib={hwm_peak:.2}",
            page0.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_wide_naive(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rss_start = rss_mib();
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let t0 = Instant::now();
    let mut stmt = conn.prepare("SELECT * FROM wide_metrics")?;
    let mut rows_out: Vec<Vec<String>> = Vec::new();
    let mut iter = stmt.query([])?;
    while let Some(row) = iter.next()? {
        let mut cells = Vec::with_capacity(50);
        cells.push(row.get::<_, i64>(0)?.to_string());
        for c in 1..50usize {
            let val = match c % 3 {
                0 => row.get::<_, i64>(c)?.to_string(),
                1 => row.get::<_, f64>(c)?.to_string(),
                _ => row.get::<_, String>(c)?,
            };
            cells.push(val);
        }
        rows_out.push(cells);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let hwm_peak = hwm_mib();
    let count = rows_out.len();
    std::hint::black_box(&rows_out);
    drop(rows_out);
    println!(
        "WIDE_NAIVE rows={count} cols=50 load_ms={elapsed_ms:.1} rss_start_mib={rss_start:.2} hwm_peak_mib={hwm_peak:.2}"
    );
    Ok(())
}

fn setup_blob_db(
    db_path: &Path,
    rows: usize,
    blob_kb: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    if db_path.exists() {
        fs::remove_file(db_path)?;
    }
    let t0 = Instant::now();
    let mut conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF;
         PRAGMA synchronous = OFF;
         CREATE TABLE attachments (
             id INTEGER PRIMARY KEY,
             filename TEXT NOT NULL,
             payload BLOB NOT NULL
         );",
    )?;
    let mut payload = vec![0xA5u8; blob_kb * 1024];
    let tx = conn.transaction()?;
    {
        let mut stmt =
            tx.prepare("INSERT INTO attachments (id, filename, payload) VALUES (?1, ?2, ?3)")?;
        for i in 1..=rows {
            payload[0] = (i & 0xFF) as u8;
            payload[1] = ((i >> 8) & 0xFF) as u8;
            stmt.execute(rusqlite::params![
                i as i64,
                format!("blob-{i:04}.bin"),
                &payload
            ])?;
        }
    }
    tx.commit()?;
    let db_size = fs::metadata(db_path)?.len() as f64 / (1024.0 * 1024.0);
    println!(
        "SETUP_BLOB rows={rows} blob_kb={blob_kb} db_size_mib={db_size:.2} elapsed_ms={:.1}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn bench_blob_cairn(
    db_path: &Path,
    dump_page_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t0 = Instant::now();
        let outcome = driver.execute_query(&ctx, "SELECT * FROM attachments").await?;
        let query_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
            RelationalExecutionOutcome::Affected { .. } => return Err("expected ResultSet".into()),
        };

        let spill_mib = fs::metadata(&handle.file_path)?.len() as f64 / (1024.0 * 1024.0);
        let hwm_after_spill = hwm_mib();
        let t_p0 = Instant::now();
        let page0 = handle.read_slice_ipc(0, 200)?;
        let p0_ms = t_p0.elapsed().as_secs_f64() * 1000.0;
        if let Some(path) = dump_page_path {
            fs::write(path, &page0)?;
        }
        let hwm_peak = hwm_mib();
        let rows = handle.total_rows;
        drop(handle);

        println!(
            "BLOB_CAIRN rows={rows} query_spill_ms={query_ms:.1} spill_file_mib={spill_mib:.2} page0_mib={:.2} p0_ms={p0_ms:.2} rss_start_mib={rss_start:.2} hwm_after_spill_mib={hwm_after_spill:.2} hwm_peak_mib={hwm_peak:.2}",
            page0.len() as f64 / (1024.0 * 1024.0)
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_blob_naive(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rss_start = rss_mib();
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let t0 = Instant::now();
    let mut stmt = conn.prepare("SELECT * FROM attachments")?;
    let mut rows_out: Vec<(i64, String, Vec<u8>)> = Vec::new();
    let mut iter = stmt.query([])?;
    while let Some(row) = iter.next()? {
        rows_out.push((row.get(0)?, row.get(1)?, row.get(2)?));
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let hwm_peak = hwm_mib();
    let count = rows_out.len();
    std::hint::black_box(&rows_out);
    drop(rows_out);
    println!(
        "BLOB_NAIVE rows={count} load_ms={elapsed_ms:.1} rss_start_mib={rss_start:.2} hwm_peak_mib={hwm_peak:.2}"
    );
    Ok(())
}

fn bench_export(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);
        let outcome = driver.execute_query(&ctx, "SELECT * FROM orders").await?;
        let handle = match outcome {
            RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
            RelationalExecutionOutcome::Affected { .. } => return Err("expected ResultSet".into()),
        };

        let cancel = CancellationToken::new();
        let opts = ExportOptions {
            table_name: Some("orders".to_string()),
            dialect: Some(SqlDialect::Sqlite),
            csv_formula_guard: true,
        };

        let mut csv_sink = CountingSink { bytes: 0 };
        let t_csv = Instant::now();
        let csv_summary = handle.export_to_writer(ExportFormat::Csv, &opts, &mut csv_sink, &cancel)?;
        let csv_ms = t_csv.elapsed().as_secs_f64() * 1000.0;
        let hwm_csv = hwm_mib();

        let mut json_sink = CountingSink { bytes: 0 };
        let t_json = Instant::now();
        let json_summary =
            handle.export_to_writer(ExportFormat::Json, &opts, &mut json_sink, &cancel)?;
        let json_ms = t_json.elapsed().as_secs_f64() * 1000.0;
        let hwm_json = hwm_mib();

        drop(handle);
        let csv_mib = csv_sink.bytes as f64 / (1024.0 * 1024.0);
        let json_mib = json_sink.bytes as f64 / (1024.0 * 1024.0);
        println!(
            "EXPORT_1M csv_rows={} csv_mib={csv_mib:.2} csv_ms={csv_ms:.1} csv_mib_per_s={:.1} hwm_csv_mib={hwm_csv:.2} json_rows={} json_mib={json_mib:.2} json_ms={json_ms:.1} json_mib_per_s={:.1} hwm_json_mib={hwm_json:.2}",
            csv_summary.rows_exported,
            csv_mib / (csv_ms / 1000.0),
            json_summary.rows_exported,
            json_mib / (json_ms / 1000.0),
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_multitab(db_path: &Path, tabs: usize) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let driver = SqliteDriver::open_file(db_path, true, Some(spill_dir.path().to_path_buf()))?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let mut handles = Vec::with_capacity(tabs);
        let mut total_rows = 0u64;
        for _ in 0..tabs {
            let outcome = driver
                .execute_query(&ctx, "SELECT * FROM orders LIMIT 100000")
                .await?;
            let handle = match outcome {
                RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
                RelationalExecutionOutcome::Affected { .. } => {
                    return Err("expected ResultSet".into())
                }
            };
            total_rows += handle.total_rows;
            handles.push(handle);
        }
        let rss_16_open = rss_mib();

        for h in &handles {
            let _ = h.read_slice_ipc(0, 200)?;
        }
        let rss_16_paged = rss_mib();
        let hwm_peak = hwm_mib();

        for h in handles.iter().skip(1) {
            h.evict_cache();
        }
        let rss_after_evict = rss_mib();

        let paths: Vec<PathBuf> = handles.iter().map(|h| h.file_path.clone()).collect();
        drop(handles);
        let all_unlinked = paths.iter().all(|p| !p.exists());
        let rss_after_close = rss_mib();

        println!(
            "MULTITAB tabs={tabs} total_rows={total_rows} rss_start_mib={rss_start:.2} rss_open_mib={rss_16_open:.2} rss_paged_mib={rss_16_paged:.2} rss_after_evict_mib={rss_after_evict:.2} rss_after_close_mib={rss_after_close:.2} hwm_peak_mib={hwm_peak:.2} all_unlinked={all_unlinked}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_schema_diff(tables: usize, cols: usize) -> Result<(), Box<dyn std::error::Error>> {
    let build_schema = |variant: bool| -> RelationalSchema {
        let mut tbls = Vec::with_capacity(tables);
        for t in 0..tables {
            let mut columns = Vec::with_capacity(cols);
            for c in 0..cols {
                let mut data_type = if c == 0 {
                    "bigint".to_string()
                } else if c % 3 == 0 {
                    "integer".to_string()
                } else {
                    "text".to_string()
                };
                if variant && t % 5 == 0 && c == cols - 1 {
                    data_type = "varchar(255)".to_string();
                }
                columns.push(ColumnMeta {
                    name: format!("col_{c:02}"),
                    data_type,
                    nullable: c != 0,
                    is_primary_key: c == 0,
                    default_expr: None,
                });
            }
            if variant && t % 4 == 0 {
                columns.push(ColumnMeta {
                    name: "audit_updated_at".to_string(),
                    data_type: "timestamptz".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: Some("NOW()".to_string()),
                });
            }
            let indexes = vec![IndexMeta {
                name: format!("idx_tbl_{t:03}_col_01"),
                columns: vec!["col_01".to_string()],
                unique: false,
            }];
            let foreign_keys = if t > 0 && t % 3 == 0 {
                vec![ForeignKeyMeta {
                    name: format!("fk_tbl_{t:03}_parent"),
                    columns: vec!["col_03".to_string()],
                    referenced_table: format!("tbl_{:03}", t - 1),
                    referenced_columns: vec!["col_00".to_string()],
                }]
            } else {
                Vec::new()
            };
            tbls.push(TableMeta {
                name: format!("tbl_{t:03}"),
                kind: "table".to_string(),
                columns,
                indexes,
                foreign_keys,
                parent_table: None,
            });
        }
        RelationalSchema {
            namespaces: vec![SchemaNamespace {
                name: "public".to_string(),
                tables: tbls,
            }],
        }
    };

    let source = build_schema(true);
    let target = build_schema(false);
    let opts = SchemaDiffOptions {
        include_destructive: false,
    };

    let t0 = Instant::now();
    let report = diff_schemas(&source, &target, SqlDialect::Postgres, &opts);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "SCHEMA_DIFF tables={tables} cols_per_table={cols} diff_items={} ddl_bytes={} elapsed_ms={elapsed_ms:.3}",
        report.items.len(),
        report.combined_sql.len()
    );
    Ok(())
}

fn setup_postgres(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    database: &str,
    rows: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let t0 = Instant::now();
        let conn_str = format!(
            "host={host} port={port} user={user} password={password} dbname={database}"
        );
        let (client, connection) = tokio_postgres::connect(&conn_str, NoTls).await?;
        let handle = tokio::spawn(async move {
            let _ = connection.await;
        });

        client
            .batch_execute(
                "DROP TABLE IF EXISTS bench_orders;
                 CREATE TABLE bench_orders (
                     id BIGINT PRIMARY KEY,
                     customer_id INTEGER NOT NULL,
                     status TEXT NOT NULL,
                     region TEXT NOT NULL,
                     amount DOUBLE PRECISION NOT NULL,
                     discount DOUBLE PRECISION NOT NULL,
                     created_at TEXT NOT NULL,
                     notes TEXT NOT NULL
                 );",
            )
            .await?;

        let insert_sql = format!(
            "INSERT INTO bench_orders (id, customer_id, status, region, amount, discount, created_at, notes)
             SELECT
                 g::BIGINT,
                 ((g % 50000) + 1)::INTEGER,
                 (ARRAY['paid','shipped','delivered','pending','refunded'])[(g % 5) + 1],
                 (ARRAY['ap-northeast-1','us-east-1','eu-west-1','ap-southeast-1'])[(g % 4) + 1],
                 ((g % 9999) * 1.25 + 10.0)::DOUBLE PRECISION,
                 ((g % 15) * 0.5)::DOUBLE PRECISION,
                 '2026-' || LPAD(((g % 12) + 1)::TEXT, 2, '0') || '-' || LPAD(((g % 28) + 1)::TEXT, 2, '0') || 'T' || LPAD((g % 24)::TEXT, 2, '0') || ':15:00Z',
                 'order-note-batch-' || LPAD((g % 1000)::TEXT, 4, '0') || '-item-' || g::TEXT
             FROM generate_series(1, {rows}) AS g;"
        );
        client.batch_execute(&insert_sql).await?;
        client.batch_execute("ANALYZE bench_orders;").await?;
        handle.abort();
        println!(
            "SETUP_POSTGRES rows={rows} elapsed_ms={:.1}",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_postgres_cairn(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    database: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let spill_dir = tempfile::tempdir()?;
        let rss_start = rss_mib();
        let opts = PostgresConnectOptions {
            engine: EngineId::Postgres,
            host: host.to_string(),
            port,
            database: database.to_string(),
            username: user.to_string(),
            password: Some(SecretString::new(password.to_string())),
            read_only: true,
            tls: TlsConfig::default(),
            spill_dir: Some(spill_dir.path().to_path_buf()),
            connect_timeout: Some(Duration::from_secs(10)),
        };
        let driver = PostgresDriver::connect(opts, None).await?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let t_query = Instant::now();
        let outcome = driver
            .execute_query(&ctx, "SELECT * FROM bench_orders")
            .await?;
        let query_ms = t_query.elapsed().as_secs_f64() * 1000.0;

        let handle = match outcome {
            RelationalExecutionOutcome::ResultSet { handle, .. } => handle,
            RelationalExecutionOutcome::Affected { .. } => return Err("expected ResultSet".into()),
        };

        let total_rows = handle.total_rows;
        let spill_size_mib = fs::metadata(&handle.file_path)?.len() as f64 / (1024.0 * 1024.0);
        let rss_after_spill = rss_mib();
        let hwm_after_spill = hwm_mib();

        let t_p0 = Instant::now();
        let _p0 = handle.read_slice_ipc(0, 200)?;
        let p0_ms = t_p0.elapsed().as_secs_f64() * 1000.0;

        let max_pages = (total_rows / 200).max(1);
        let mut seek_samples = Vec::with_capacity(100);
        for k in 0..100u64 {
            let off = ((k * 9_973) % max_pages) * 200;
            let ts = Instant::now();
            let _ = handle.read_slice_ipc(off, 200)?;
            seek_samples.push(ts.elapsed().as_secs_f64() * 1000.0);
        }
        seek_samples.sort_by(f64::total_cmp);
        let p50_seek = seek_samples[50];
        let p95_seek = seek_samples[95];
        let hwm_peak = hwm_mib();

        let spill_path = handle.file_path.clone();
        drop(handle);
        let unlinked = !spill_path.exists();
        let rss_after_drop = rss_mib();

        println!(
            "POSTGRES_CAIRN rows={total_rows} query_spill_ms={query_ms:.1} spill_file_mib={spill_size_mib:.2} p0_ms={p0_ms:.3} seek100_p50_ms={p50_seek:.3} seek100_p95_ms={p95_seek:.3} rss_start_mib={rss_start:.2} rss_after_spill_mib={rss_after_spill:.2} rss_after_drop_mib={rss_after_drop:.2} hwm_after_spill_mib={hwm_after_spill:.2} hwm_peak_mib={hwm_peak:.2} spill_unlinked={unlinked}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_postgres_naive(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    database: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let rss_start = rss_mib();
        let conn_str = format!(
            "host={host} port={port} user={user} password={password} dbname={database}"
        );
        let (client, connection) = tokio_postgres::connect(&conn_str, NoTls).await?;
        let conn_handle = tokio::spawn(async move {
            let _ = connection.await;
        });

        let t0 = Instant::now();
        let pg_rows = client.query("SELECT * FROM bench_orders", &[]).await?;
        let mut rows_out: Vec<[String; 8]> = Vec::with_capacity(pg_rows.len());
        for row in &pg_rows {
            rows_out.push([
                row.get::<_, i64>(0).to_string(),
                row.get::<_, i32>(1).to_string(),
                row.get::<_, String>(2),
                row.get::<_, String>(3),
                row.get::<_, f64>(4).to_string(),
                row.get::<_, f64>(5).to_string(),
                row.get::<_, String>(6),
                row.get::<_, String>(7),
            ]);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let rss_loaded = rss_mib();
        let hwm_peak = hwm_mib();
        let count = rows_out.len();
        std::hint::black_box(&rows_out);
        drop(rows_out);
        drop(pg_rows);
        conn_handle.abort();

        println!(
            "POSTGRES_NAIVE rows={count} load_ms={elapsed_ms:.1} rss_start_mib={rss_start:.2} rss_loaded_mib={rss_loaded:.2} hwm_peak_mib={hwm_peak:.2}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_ndjson_cairn(docs: usize) -> Result<(), Box<dyn std::error::Error>> {
    let spill_dir = tempfile::tempdir()?;
    let rss_start = rss_mib();
    let t0 = Instant::now();
    let mut writer = NdjsonPageWriter::create(spill_dir.path())?;
    for i in 0..docs {
        let line = format!(
            "{{\"_id\":\"doc-{i:07}\",\"userId\":{},\"tier\":\"{}\",\"active\":{},\"score\":{:.2},\"tags\":[\"db\",\"bench\",\"tier-{}\"],\"meta\":{{\"region\":\"ap-northeast-1\",\"seq\":{i}}}}}",
            i % 25_000,
            if i % 3 == 0 { "pro" } else { "free" },
            i % 2 == 0,
            (i % 1000) as f64 / 10.0,
            i % 5
        );
        writer.push_json_line(&line)?;
    }
    let handle = writer.finish()?;
    let spill_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let file_mib = fs::metadata(&handle.data_path)?.len() as f64 / (1024.0 * 1024.0);
    let rss_after_spill = rss_mib();

    let mut seeks = Vec::with_capacity(100);
    let max_pages = (docs as u64 / 100).saturating_sub(1).max(1);
    for k in 0..100u64 {
        let off = ((k * 997) % max_pages) * 100;
        let ts = Instant::now();
        let _ = handle.read_slice(off, 100)?;
        seeks.push(ts.elapsed().as_secs_f64() * 1000.0);
    }
    seeks.sort_by(f64::total_cmp);
    let p50_seek = seeks[50];
    let p95_seek = seeks[95];
    let hwm_peak = hwm_mib();

    let spill_path = handle.data_path.clone();
    drop(handle);
    let unlinked = !spill_path.exists();
    println!(
        "NDJSON_CAIRN docs={docs} spill_ms={spill_ms:.1} file_mib={file_mib:.2} seek100_p50_ms={p50_seek:.3} seek100_p95_ms={p95_seek:.3} rss_start_mib={rss_start:.2} rss_after_spill_mib={rss_after_spill:.2} hwm_peak_mib={hwm_peak:.2} spill_unlinked={unlinked}"
    );
    Ok(())
}

fn bench_ndjson_naive(docs: usize) -> Result<(), Box<dyn std::error::Error>> {
    let rss_start = rss_mib();
    let t0 = Instant::now();
    let mut parsed: Vec<serde_json::Value> = Vec::with_capacity(docs);
    for i in 0..docs {
        let line = format!(
            "{{\"_id\":\"doc-{i:07}\",\"userId\":{},\"tier\":\"{}\",\"active\":{},\"score\":{:.2},\"tags\":[\"db\",\"bench\",\"tier-{}\"],\"meta\":{{\"region\":\"ap-northeast-1\",\"seq\":{i}}}}}",
            i % 25_000,
            if i % 3 == 0 { "pro" } else { "free" },
            i % 2 == 0,
            (i % 1000) as f64 / 10.0,
            i % 5
        );
        parsed.push(serde_json::from_str(&line)?);
    }
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let rss_loaded = rss_mib();
    let hwm_peak = hwm_mib();
    let count = parsed.len();
    std::hint::black_box(&parsed);
    drop(parsed);
    println!(
        "NDJSON_NAIVE docs={count} load_ms={load_ms:.1} rss_start_mib={rss_start:.2} rss_loaded_mib={rss_loaded:.2} hwm_peak_mib={hwm_peak:.2}"
    );
    Ok(())
}

fn bench_lexer(stmts: usize) -> Result<(), Box<dyn std::error::Error>> {
    let mut script = String::with_capacity(stmts * 88);
    for i in 0..stmts {
        if i % 10 == 0 {
            script.push_str(&format!(
                "UPDATE orders SET status = 'shipped' WHERE id = {i};\n"
            ));
        } else {
            script.push_str(&format!(
                "SELECT id, customer_id, amount FROM orders WHERE customer_id = {} AND status = 'paid';\n",
                i % 50_000
            ));
        }
    }
    let bytes = script.len();
    let t0 = Instant::now();
    let parts = split_statements(&script, SqlDialect::Postgres);
    let mut read_count = 0usize;
    let mut write_count = 0usize;
    for part in &parts {
        if part.kind == StatementKind::Read {
            read_count += 1;
        } else {
            write_count += 1;
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "LEXER_10K stmts={stmts} bytes={bytes} parsed={} read={read_count} write={write_count} elapsed_ms={ms:.2} mib_per_sec={:.1}",
        parts.len(),
        (bytes as f64 / (1024.0 * 1024.0)) / (ms / 1000.0)
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--setup-sqlite") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let rows: usize = args
                .get(3)
                .map_or(1_000_000, |s| s.parse().unwrap_or(1_000_000));
            setup_sqlite_db(&db, rows)?;
        }
        Some("--bench-sqlite-cairn") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let dump = args.get(3).map(PathBuf::from);
            bench_sqlite_cairn(&db, dump)?;
        }
        Some("--bench-sqlite-naive") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            bench_sqlite_naive(&db)?;
        }
        Some("--bench-sqlite-progressive-db") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            bench_sqlite_progressive_db(&db)?;
        }
        Some("--bench-sqlite-progressive-cte") => {
            let rows: usize = args
                .get(2)
                .map_or(10_000_000, |s| s.parse().unwrap_or(10_000_000));
            bench_sqlite_progressive_cte(rows)?;
        }
        Some("--bench-postgres-progressive-table") => {
            let host = args.get(2).ok_or("missing host")?;
            let port: u16 = args.get(3).ok_or("missing port")?.parse()?;
            let user = args.get(4).ok_or("missing user")?;
            let pass = args.get(5).ok_or("missing password")?;
            let db = args.get(6).ok_or("missing db")?;
            bench_postgres_progressive_table(host, port, user, pass, db)?;
        }
        Some("--bench-postgres-progressive") => {
            let host = args.get(2).ok_or("missing host")?;
            let port: u16 = args.get(3).ok_or("missing port")?.parse()?;
            let user = args.get(4).ok_or("missing user")?;
            let pass = args.get(5).ok_or("missing password")?;
            let db = args.get(6).ok_or("missing db")?;
            let rows: usize = args
                .get(7)
                .map_or(10_000_000, |s| s.parse().unwrap_or(10_000_000));
            bench_postgres_progressive(host, port, user, pass, db, rows)?;
        }
        Some("--setup-wide") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let rows: usize = args
                .get(3)
                .map_or(100_000, |s| s.parse().unwrap_or(100_000));
            setup_wide_db(&db, rows)?;
        }
        Some("--bench-wide-cairn") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let dump = args.get(3).map(PathBuf::from);
            bench_wide_cairn(&db, dump)?;
        }
        Some("--bench-wide-naive") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            bench_wide_naive(&db)?;
        }
        Some("--setup-blob") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let rows: usize = args.get(3).map_or(2_000, |s| s.parse().unwrap_or(2_000));
            let kb: usize = args.get(4).map_or(128, |s| s.parse().unwrap_or(128));
            setup_blob_db(&db, rows, kb)?;
        }
        Some("--bench-blob-cairn") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let dump = args.get(3).map(PathBuf::from);
            bench_blob_cairn(&db, dump)?;
        }
        Some("--bench-blob-naive") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            bench_blob_naive(&db)?;
        }
        Some("--bench-export") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            bench_export(&db)?;
        }
        Some("--bench-multitab") => {
            let db = PathBuf::from(args.get(2).ok_or("missing db path")?);
            let tabs: usize = args.get(3).map_or(16, |s| s.parse().unwrap_or(16));
            bench_multitab(&db, tabs)?;
        }
        Some("--bench-schema-diff") => {
            let tables: usize = args.get(2).map_or(100, |s| s.parse().unwrap_or(100));
            let cols: usize = args.get(3).map_or(15, |s| s.parse().unwrap_or(15));
            bench_schema_diff(tables, cols)?;
        }
        Some("--setup-postgres") => {
            let host = args.get(2).ok_or("missing host")?;
            let port: u16 = args.get(3).ok_or("missing port")?.parse()?;
            let user = args.get(4).ok_or("missing user")?;
            let pass = args.get(5).ok_or("missing password")?;
            let db = args.get(6).ok_or("missing db")?;
            let rows: usize = args
                .get(7)
                .map_or(1_000_000, |s| s.parse().unwrap_or(1_000_000));
            setup_postgres(host, port, user, pass, db, rows)?;
        }
        Some("--bench-postgres-cairn") => {
            let host = args.get(2).ok_or("missing host")?;
            let port: u16 = args.get(3).ok_or("missing port")?.parse()?;
            let user = args.get(4).ok_or("missing user")?;
            let pass = args.get(5).ok_or("missing password")?;
            let db = args.get(6).ok_or("missing db")?;
            bench_postgres_cairn(host, port, user, pass, db)?;
        }
        Some("--bench-postgres-naive") => {
            let host = args.get(2).ok_or("missing host")?;
            let port: u16 = args.get(3).ok_or("missing port")?.parse()?;
            let user = args.get(4).ok_or("missing user")?;
            let pass = args.get(5).ok_or("missing password")?;
            let db = args.get(6).ok_or("missing db")?;
            bench_postgres_naive(host, port, user, pass, db)?;
        }
        Some("--bench-ndjson-cairn") => {
            let docs: usize = args
                .get(2)
                .map_or(100_000, |s| s.parse().unwrap_or(100_000));
            bench_ndjson_cairn(docs)?;
        }
        Some("--bench-ndjson-naive") => {
            let docs: usize = args
                .get(2)
                .map_or(100_000, |s| s.parse().unwrap_or(100_000));
            bench_ndjson_naive(docs)?;
        }
        Some("--bench-lexer") => {
            let stmts: usize = args.get(2).map_or(10_000, |s| s.parse().unwrap_or(10_000));
            bench_lexer(stmts)?;
        }
        _ => {
            eprintln!("Usage: bench_sql_pager --setup-sqlite|--bench-sqlite-cairn|--bench-sqlite-naive|--setup-wide|--bench-wide-cairn|--bench-wide-naive|--setup-blob|--bench-blob-cairn|--bench-blob-naive|--bench-export|--bench-multitab|--bench-schema-diff|--setup-postgres|--bench-postgres-cairn|--bench-postgres-naive|--bench-ndjson-cairn|--bench-ndjson-naive|--bench-lexer");
        }
    }
    Ok(())
}
