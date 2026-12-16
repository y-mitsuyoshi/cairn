//! SQLite driver implementing `DataSourceDriver` and `RelationalDriver`.

pub mod arrow_bridge;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::driver::TableInfoSummary;
use cairn_core::{
    default_spill_dir, now_epoch_ms, parse_sqlite_explain_rows, split_statements, CairnError,
    CairnResult, ColumnMeta, DataSourceDriver, EngineId, ExecutionContext, ExplainPlanResult,
    ForeignKeyMeta, HealthStatus, IndexMeta, Paradigm, ProgressiveArrowHandle,
    ProgressiveExecutionOutcome, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, ServerMetricItem, ServerMetricsSnapshot, SqlDialect, StatementKind, TableMeta,
};
use rusqlite::limits::Limit;
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::sqlite::arrow_bridge::{
    map_sqlite_error, stream_statement_progressive, stream_statement_to_arrow_cancellable,
};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const INTERRUPT_RETRY_INTERVAL: Duration = Duration::from_millis(5);

type ActiveRequests = HashMap<Uuid, (Arc<AtomicBool>, CancellationToken)>;

/// Pure-Rust / bundled SQLite driver supporting true Read-Only open flags,
/// interrupt-based cancellation, schema introspection, and Arrow IPC spilling.
pub struct SqliteDriver {
    conn: Arc<Mutex<Connection>>,
    interrupt_handle: Arc<InterruptHandle>,
    active_requests: Arc<Mutex<ActiveRequests>>,
    active_stream: Arc<Mutex<Option<Arc<ProgressiveArrowHandle>>>>,
    spill_dir: PathBuf,
    opened_read_only: bool,
    read_only: Arc<AtomicBool>,
}

impl SqliteDriver {
    /// Open a file-backed SQLite database.
    ///
    /// Uses `SQLITE_OPEN_FULL_MUTEX` (serialized mode) so concurrent `sqlite3_interrupt()`
    /// from Tokio cancellation watchers is strictly thread-safe.
    /// When `read_only` is true, SQLite is opened strictly with `SQLITE_OPEN_READ_ONLY`
    /// and additionally protected with `PRAGMA query_only = ON`.
    pub fn open_file(
        path: impl AsRef<Path>,
        read_only: bool,
        spill_dir: Option<PathBuf>,
    ) -> CairnResult<Self> {
        let flags = if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_FULL_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_FULL_MUTEX
        };

        let conn = Connection::open_with_flags(path.as_ref(), flags).map_err(map_sqlite_error)?;
        Self::from_connection(conn, read_only, read_only, spill_dir)
    }

    /// Open an in-memory SQLite database (useful for scratchpads and E2E tests).
    pub fn open_in_memory(read_only: bool, spill_dir: Option<PathBuf>) -> CairnResult<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX;
        let conn = Connection::open_in_memory_with_flags(flags).map_err(map_sqlite_error)?;
        Self::from_connection(conn, false, read_only, spill_dir)
    }

    fn from_connection(
        conn: Connection,
        opened_read_only: bool,
        read_only: bool,
        spill_dir: Option<PathBuf>,
    ) -> CairnResult<Self> {
        let _ = conn.busy_timeout(Duration::from_millis(5_000));
        // Low-memory desktop SQLite caps (4 MiB page cache, zero mmap virtual bloat).
        let _ = conn.pragma_update(None, "cache_size", -4_096_i64);
        let _ = conn.pragma_update(None, "mmap_size", 0_i64);
        // Block `ATTACH DATABASE` at the SQLite C engine level to protect Cairn's internal store (L1).
        let _ = conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
        if read_only {
            conn.pragma_update(None, "query_only", true)
                .map_err(map_sqlite_error)?;
        } else {
            let _ = conn.pragma_update(None, "foreign_keys", true);
        }
        let interrupt_handle = Arc::new(conn.get_interrupt_handle());

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            interrupt_handle,
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            active_stream: Arc::new(Mutex::new(None)),
            spill_dir: spill_dir.unwrap_or_else(default_spill_dir),
            opened_read_only,
            read_only: Arc::new(AtomicBool::new(read_only)),
        })
    }

    /// Stop any background progressive stream currently holding the SQLite connection mutex
    /// and wait briefly for it to release the lock cleanly.
    async fn stop_active_stream(&self) {
        let prev = self.active_stream.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = prev {
            handle.cancel();
            self.interrupt_handle.interrupt();
            let _ = handle.wait_stopped(Duration::from_secs(5)).await;
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    /// Fetch table/view `CREATE` DDL from `sqlite_master`.
    pub async fn fetch_table_ddl(
        &self,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let conn = Arc::clone(&self.conn);
        let ns = namespace.map(str::to_string);
        let table_name = table.to_string();

        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            let master_table = match ns.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None | Some("main") => "sqlite_master".to_string(),
                Some(schema) => format!("{}.sqlite_master", quote_sqlite_ident(schema)),
            };
            let sql_query = format!(
                "SELECT sql FROM {master_table} WHERE name = ?1 AND type IN ('table', 'view') LIMIT 1"
            );
            let ddl: Option<String> = guard
                .query_row(&sql_query, [&table_name], |row| row.get(0))
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        CairnError::not_found(format!("table or view `{table_name}` not found"))
                    }
                    other => map_sqlite_error(other),
                })?;
            ddl.ok_or_else(|| {
                CairnError::not_found(format!("DDL not available for `{table_name}`"))
            })
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite ddl task failed: {e}")))?
    }

    /// Dynamically toggle SQLite `PRAGMA query_only` on connections opened read-write.
    pub async fn apply_read_only(&self, read_only: bool) -> CairnResult<()> {
        if !read_only && self.opened_read_only {
            return Err(CairnError::read_only_violation(
                "SQLite file was opened with SQLITE_OPEN_READ_ONLY; reconnect in read-write mode to disable read-only",
            ));
        }
        let conn = Arc::clone(&self.conn);
        let ro_flag = Arc::clone(&self.read_only);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            guard
                .pragma_update(None, "query_only", read_only)
                .map_err(map_sqlite_error)?;
            ro_flag.store(read_only, Ordering::SeqCst);
            Ok(())
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite set_read_only task failed: {e}")))?
    }

    /// List attached SQLite databases (`PRAGMA database_list`).
    pub async fn list_databases_impl(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            let mut stmt = guard
                .prepare("PRAGMA database_list")
                .map_err(map_sqlite_error)?;
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(map_sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_error)?;
            Ok(names)
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite database_list task failed: {e}")))?
    }

    /// Collect raw SQLite engine diagnostics (`page_count`, `page_size`, `freelist_count`,
    /// `journal_mode`, `cache_size`, `foreign_keys`).
    pub async fn fetch_metrics_raw(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<(i64, i64, i64, String, i64, i64)> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            let page_count: i64 = guard
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap_or(0);
            let page_size: i64 = guard
                .query_row("PRAGMA page_size", [], |r| r.get(0))
                .unwrap_or(4096);
            let freelist_count: i64 = guard
                .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                .unwrap_or(0);
            let journal_mode: String = guard
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap_or_else(|_| "unknown".to_string());
            let cache_size: i64 = guard
                .query_row("PRAGMA cache_size", [], |r| r.get(0))
                .unwrap_or(0);
            let foreign_keys: i64 = guard
                .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
                .unwrap_or(0);
            Ok((
                page_count,
                page_size,
                freelist_count,
                journal_mode,
                cache_size,
                foreign_keys,
            ))
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite metrics task failed: {e}")))?
    }

    /// Execute `EXPLAIN QUERY PLAN` and return raw `(id, parent, notused, detail)` rows.
    pub async fn fetch_explain_query_plan_rows(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<Vec<(i64, i64, i64, String)>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let cleaned = crate::strip_leading_explain_prefix(sql);
        let explain_sql = format!("EXPLAIN QUERY PLAN {cleaned}");
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            let mut stmt = guard.prepare(&explain_sql).map_err(map_sqlite_error)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .map_err(map_sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_error)?;
            Ok(rows)
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite explain task failed: {e}")))?
    }
}

fn quote_sqlite_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

#[async_trait]
impl DataSourceDriver for SqliteDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Sqlite
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let conn = Arc::clone(&self.conn);
        let started = Instant::now();

        let version: String = tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            guard
                .query_row("SELECT sqlite_version()", [], |r| r.get::<_, String>(0))
                .map_err(map_sqlite_error)
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite ping task failed: {e}")))??;

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("SQLite {version}")),
            detail: if self.is_read_only() {
                Some("read-only".to_string())
            } else {
                Some("read-write".to_string())
            },
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        self.stop_active_stream().await;
        self.interrupt_handle.interrupt();
        // Flush and truncate WAL on read-write connections so Windows file deletion/reset
        // never hits lingering `-wal`/`-shm` handles.
        if !self.opened_read_only && !self.is_read_only() {
            let conn = Arc::clone(&self.conn);
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(guard) = conn.lock() {
                    let _ = guard.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                }
            })
            .await;
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for SqliteDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let conn = Arc::clone(&self.conn);
        let cancel = ctx.cancel.clone();

        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;

            let mut table_stmt = guard
                .prepare(
                    "SELECT name, type FROM sqlite_master \
                     WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                     ORDER BY name",
                )
                .map_err(map_sqlite_error)?;

            let table_entries: Vec<(String, String)> = table_stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(map_sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_error)?;

            let mut tables = Vec::with_capacity(table_entries.len());
            for (table_name, table_kind) in table_entries {
                if cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                let quoted = quote_sqlite_ident(&table_name);

                let mut col_stmt = guard
                    .prepare(&format!("PRAGMA table_info({quoted})"))
                    .map_err(map_sqlite_error)?;
                let columns: Vec<ColumnMeta> = col_stmt
                    .query_map([], |row| {
                        let name: String = row.get(1)?;
                        let data_type: String = row.get(2)?;
                        let not_null: i64 = row.get(3)?;
                        let default_expr: Option<String> = row.get(4)?;
                        let pk: i64 = row.get(5)?;
                        Ok(ColumnMeta {
                            name,
                            data_type: if data_type.is_empty() {
                                "ANY".to_string()
                            } else {
                                data_type
                            },
                            nullable: not_null == 0,
                            is_primary_key: pk > 0,
                            default_expr,
                        })
                    })
                    .map_err(map_sqlite_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_error)?;

                let mut idx_list_stmt = guard
                    .prepare(&format!("PRAGMA index_list({quoted})"))
                    .map_err(map_sqlite_error)?;
                let idx_entries: Vec<(String, bool)> = idx_list_stmt
                    .query_map([], |row| {
                        let name: String = row.get(1)?;
                        let unique: i64 = row.get(2)?;
                        Ok((name, unique != 0))
                    })
                    .map_err(map_sqlite_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_error)?;

                let mut indexes = Vec::with_capacity(idx_entries.len());
                for (idx_name, unique) in idx_entries {
                    let quoted_idx = quote_sqlite_ident(&idx_name);
                    let mut idx_info_stmt = guard
                        .prepare(&format!("PRAGMA index_info({quoted_idx})"))
                        .map_err(map_sqlite_error)?;
                    let idx_cols: Vec<String> = idx_info_stmt
                        .query_map([], |row| row.get::<_, Option<String>>(2))
                        .map_err(map_sqlite_error)?
                        .filter_map(|r| match r {
                            Ok(Some(col)) => Some(Ok(col)),
                            Ok(None) => None,
                            Err(e) => Some(Err(e)),
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(map_sqlite_error)?;

                    indexes.push(IndexMeta {
                        name: idx_name,
                        columns: idx_cols,
                        unique,
                    });
                }

                let mut fk_stmt = guard
                    .prepare(&format!("PRAGMA foreign_key_list({quoted})"))
                    .map_err(map_sqlite_error)?;
                let fk_rows: Vec<(i64, i64, String, String, Option<String>)> = fk_stmt
                    .query_map([], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    })
                    .map_err(map_sqlite_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_error)?;

                let mut fk_grouped: BTreeMap<i64, (String, Vec<(i64, String, Option<String>)>)> =
                    BTreeMap::new();
                for (fk_id, seq, ref_table, from_col, to_col) in fk_rows {
                    let entry = fk_grouped
                        .entry(fk_id)
                        .or_insert_with(|| (ref_table, Vec::new()));
                    entry.1.push((seq, from_col, to_col));
                }

                let mut foreign_keys = Vec::with_capacity(fk_grouped.len());
                for (fk_id, (referenced_table, mut pairs)) in fk_grouped {
                    pairs.sort_by_key(|(seq, _, _)| *seq);
                    let mut fk_cols = Vec::with_capacity(pairs.len());
                    let mut ref_cols = Vec::with_capacity(pairs.len());
                    for (_, from_col, to_col) in pairs {
                        fk_cols.push(from_col);
                        if let Some(rc) = to_col {
                            ref_cols.push(rc);
                        }
                    }
                    foreign_keys.push(ForeignKeyMeta {
                        name: format!("fk_{table_name}_{fk_id}"),
                        columns: fk_cols,
                        referenced_table,
                        referenced_columns: ref_cols,
                    });
                }

                tables.push(TableMeta {
                    name: table_name,
                    kind: table_kind,
                    columns,
                    indexes,
                    foreign_keys,
                    parent_table: None,
                });
            }

            Ok(RelationalSchema {
                namespaces: vec![SchemaNamespace {
                    name: "main".to_string(),
                    tables,
                }],
            })
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite introspect task failed: {e}")))?
    }

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        self.stop_active_stream().await;

        let stmts = split_statements(sql, SqlDialect::Sqlite);
        if (self.is_read_only() || ctx.read_only)
            && stmts.iter().any(|s| s.kind != StatementKind::Read)
        {
            return Err(CairnError::read_only_violation(
                "SQLite Read-Only mode blocks write, DDL, session-mutating PRAGMA, and transaction statements",
            ));
        }
        if stmts.is_empty() {
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: 0,
                elapsed_ms: 0,
            });
        }
        let stmt_sqls: Vec<String> = stmts.into_iter().map(|s| s.raw_slice).collect();

        let request_id = ctx.request_id;
        let conn = Arc::clone(&self.conn);
        let interrupt = Arc::clone(&self.interrupt_handle);
        let active_requests = Arc::clone(&self.active_requests);
        let spill_dir = self.spill_dir.clone();
        let request_cancel = ctx.cancel.child_token();

        // Watch per-request CancellationToken and issue sqlite3_interrupt() ONLY while
        // this query actually holds the SQLite connection mutex (`in_flight == true`).
        let in_flight = Arc::new(AtomicBool::new(false));
        {
            let mut active = active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, (Arc::clone(&in_flight), request_cancel.clone()));
        }

        let watcher_interrupt = Arc::clone(&interrupt);
        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let watcher_done_blocking = watcher_done.clone();
        let watcher_cancel = request_cancel.clone();
        let in_flight_watcher = Arc::clone(&in_flight);
        let in_flight_blocking = Arc::clone(&in_flight);
        let watcher_handle = tokio::spawn(async move {
            tokio::select! {
                () = watcher_cancel.cancelled() => {
                    loop {
                        if in_flight_watcher.load(Ordering::Acquire) {
                            watcher_interrupt.interrupt();
                        }
                        tokio::select! {
                            () = watcher_done_child.cancelled() => break,
                            () = tokio::time::sleep(INTERRUPT_RETRY_INTERVAL) => {}
                        }
                    }
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let blocking_cancel = request_cancel;
        let started = Instant::now();
        let exec_res = tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;
            in_flight_blocking.store(true, Ordering::Release);

            let inner = (|| {
                let mut total_affected = 0u64;
                let mut last_result_set: Option<RelationalExecutionOutcome> = None;

                for stmt_sql in &stmt_sqls {
                    if blocking_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }

                    let mut stmt = guard.prepare(stmt_sql).map_err(map_sqlite_error)?;
                    if blocking_cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }

                    if stmt.column_count() > 0 {
                        let (handle, columns) = stream_statement_to_arrow_cancellable(
                            &mut stmt,
                            &spill_dir,
                            &blocking_cancel,
                        )?;
                        let elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        last_result_set = Some(RelationalExecutionOutcome::ResultSet {
                            handle,
                            columns,
                            elapsed_ms,
                        });
                    } else {
                        let affected = stmt.execute([]).map_err(map_sqlite_error)?;
                        total_affected = total_affected.saturating_add(affected as u64);
                    }
                }

                if let Some(rs) = last_result_set {
                    Ok(rs)
                } else {
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    Ok(RelationalExecutionOutcome::Affected {
                        rows_affected: total_affected,
                        elapsed_ms,
                    })
                }
            })();

            // Clear `in_flight` and cancel watcher BEFORE dropping `guard` so a stray
            // `sqlite3_interrupt()` can never strike a queued sibling query on the same connection.
            in_flight_blocking.store(false, Ordering::Release);
            watcher_done_blocking.cancel();
            drop(guard);
            inner
        })
        .await;

        in_flight.store(false, Ordering::Release);
        watcher_done.cancel();
        let _ = watcher_handle.await;

        if let Ok(mut active) = active_requests.lock() {
            active.remove(&request_id);
        }

        exec_res.map_err(|e| CairnError::internal(format!("sqlite execute task failed: {e}")))?
    }

    async fn execute_query_progressive(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<ProgressiveExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let stmts = split_statements(sql, SqlDialect::Sqlite);
        if (self.is_read_only() || ctx.read_only)
            && stmts.iter().any(|s| s.kind != StatementKind::Read)
        {
            return Err(CairnError::read_only_violation(
                "SQLite Read-Only mode blocks write, DDL, session-mutating PRAGMA, and transaction statements",
            ));
        }
        if stmts.len() != 1 || stmts[0].kind != StatementKind::Read {
            return Ok(ProgressiveExecutionOutcome::Complete(
                self.execute_query(ctx, sql).await?,
            ));
        }

        self.stop_active_stream().await;
        let stmt_sql = stmts[0].raw_slice.clone();

        let request_id = ctx.request_id;
        let conn = Arc::clone(&self.conn);
        let interrupt = Arc::clone(&self.interrupt_handle);
        let active_requests = Arc::clone(&self.active_requests);
        let active_stream = Arc::clone(&self.active_stream);
        let spill_dir = self.spill_dir.clone();
        let request_cancel = ctx.cancel.child_token();

        let in_flight = Arc::new(AtomicBool::new(false));
        {
            let mut active = active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, (Arc::clone(&in_flight), request_cancel.clone()));
        }

        let watcher_interrupt = Arc::clone(&interrupt);
        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let watcher_done_blocking = watcher_done.clone();
        let watcher_cancel = request_cancel.clone();
        let in_flight_watcher = Arc::clone(&in_flight);
        let in_flight_blocking = Arc::clone(&in_flight);
        let watcher_handle = tokio::spawn(async move {
            tokio::select! {
                () = watcher_cancel.cancelled() => {
                    loop {
                        if in_flight_watcher.load(Ordering::Acquire) {
                            watcher_interrupt.interrupt();
                        }
                        tokio::select! {
                            () = watcher_done_child.cancelled() => break,
                            () = tokio::time::sleep(INTERRUPT_RETRY_INTERVAL) => {}
                        }
                    }
                }
                () = watcher_done_child.cancelled() => {}
            }
        });

        let (first_tx, first_rx) = oneshot::channel();
        let started = Instant::now();
        let blocking_cancel = request_cancel;

        // Supervisor task owns the blocking streaming worker and guarantees cleanup of
        // `in_flight`, `watcher_handle`, and `active_requests` even after `execute_query_progressive`
        // returns Segment 0 early.
        tokio::spawn(async move {
            let active_stream_blocking = Arc::clone(&active_stream);
            let in_flight_post = Arc::clone(&in_flight);
            let join_res = tokio::task::spawn_blocking(move || {
                let guard = match conn.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        let _ = first_tx.send(Err(CairnError::internal(
                            "sqlite connection mutex poisoned",
                        )));
                        return;
                    }
                };
                in_flight_blocking.store(true, Ordering::Release);

                if blocking_cancel.is_cancelled() {
                    let _ = first_tx.send(Err(CairnError::Cancelled));
                } else {
                    match guard.prepare(&stmt_sql).map_err(map_sqlite_error) {
                        Ok(mut stmt) => {
                            if blocking_cancel.is_cancelled() {
                                let _ = first_tx.send(Err(CairnError::Cancelled));
                            } else if stmt.column_count() > 0 {
                                stream_statement_progressive(
                                    &mut stmt,
                                    &spill_dir,
                                    &blocking_cancel,
                                    started,
                                    &active_stream_blocking,
                                    first_tx,
                                );
                            } else {
                                let exec = stmt.execute([]).map_err(map_sqlite_error);
                                let elapsed_ms = u64::try_from(started.elapsed().as_millis())
                                    .unwrap_or(u64::MAX);
                                let _ = first_tx.send(exec.map(|affected| {
                                    ProgressiveExecutionOutcome::Complete(
                                        RelationalExecutionOutcome::Affected {
                                            rows_affected: affected as u64,
                                            elapsed_ms,
                                        },
                                    )
                                }));
                            }
                        }
                        Err(e) => {
                            let _ = first_tx.send(Err(e));
                        }
                    }
                }

                in_flight_blocking.store(false, Ordering::Release);
                watcher_done_blocking.cancel();
                drop(guard);
            })
            .await;

            let _ = join_res;
            in_flight_post.store(false, Ordering::Release);
            watcher_done.cancel();
            let _ = watcher_handle.await;
            if let Ok(mut active) = active_requests.lock() {
                active.remove(&request_id);
            }
        });

        first_rx.await.map_err(|_| {
            CairnError::internal("sqlite progressive query worker terminated unexpectedly")
        })?
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let entry = {
            let active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.get(&request_id).cloned()
        };
        if let Some((in_flight, token)) = entry {
            token.cancel();
            if in_flight.load(Ordering::Acquire) {
                self.interrupt_handle.interrupt();
            }
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        self.fetch_table_ddl(namespace, table).await
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.apply_read_only(read_only).await
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        self.list_databases_impl(ctx).await
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        let (page_count, page_size, freelist_count, journal_mode, cache_size, foreign_keys) =
            self.fetch_metrics_raw(ctx).await?;
        let db_bytes = page_count.saturating_mul(page_size).max(0) as u64;
        let free_bytes = freelist_count.saturating_mul(page_size).max(0) as u64;

        let metrics = vec![
            ServerMetricItem {
                key: "database_size_kb".to_string(),
                label: "Database Size".to_string(),
                value: format!("{:.2}", db_bytes as f64 / 1024.0),
                unit: Some("KiB".to_string()),
                category: "storage".to_string(),
            },
            ServerMetricItem {
                key: "page_count".to_string(),
                label: "Page Count".to_string(),
                value: page_count.to_string(),
                unit: Some("pages".to_string()),
                category: "storage".to_string(),
            },
            ServerMetricItem {
                key: "page_size".to_string(),
                label: "Page Size".to_string(),
                value: page_size.to_string(),
                unit: Some("bytes".to_string()),
                category: "storage".to_string(),
            },
            ServerMetricItem {
                key: "freelist_count".to_string(),
                label: "Freelist Pages".to_string(),
                value: format!("{freelist_count} ({:.2} KiB)", free_bytes as f64 / 1024.0),
                unit: None,
                category: "storage".to_string(),
            },
            ServerMetricItem {
                key: "journal_mode".to_string(),
                label: "Journal Mode".to_string(),
                value: journal_mode.clone(),
                unit: None,
                category: "engine".to_string(),
            },
            ServerMetricItem {
                key: "cache_size".to_string(),
                label: "Cache Size".to_string(),
                value: cache_size.to_string(),
                unit: None,
                category: "memory".to_string(),
            },
            ServerMetricItem {
                key: "foreign_keys".to_string(),
                label: "Foreign Keys".to_string(),
                value: if foreign_keys != 0 { "ON" } else { "OFF" }.to_string(),
                unit: None,
                category: "engine".to_string(),
            },
        ];

        Ok(ServerMetricsSnapshot {
            engine: EngineId::Sqlite,
            summary: format!("SQLite ({journal_mode}, {page_count} pages × {page_size}B)"),
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        _analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        let rows = self.fetch_explain_query_plan_rows(ctx, sql).await?;
        // SQLite EXPLAIN QUERY PLAN never executes the query, so `analyzed` is always false.
        Ok(parse_sqlite_explain_rows(&rows, false))
    }

    async fn get_table_info(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<TableInfoSummary> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let conn = Arc::clone(&self.conn);
        let schema_name = namespace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
            .to_string();
        let table_name = table.to_string();

        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| CairnError::internal("sqlite connection mutex poisoned"))?;

            let master_table = if schema_name == "main" {
                "sqlite_master".to_string()
            } else {
                format!("{}.sqlite_master", quote_sqlite_ident(&schema_name))
            };
            let meta_sql = format!(
                "SELECT type, sql FROM {master_table} WHERE name = ?1 AND type IN ('table', 'view') LIMIT 1"
            );
            let (table_type, ddl): (String, Option<String>) = guard
                .query_row(&meta_sql, [&table_name], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        CairnError::not_found(format!("SQLite table or view `{table_name}` not found"))
                    }
                    other => map_sqlite_error(other),
                })?;

            let qualified = if schema_name == "main" {
                quote_sqlite_ident(&table_name)
            } else {
                format!(
                    "{}.{}",
                    quote_sqlite_ident(&schema_name),
                    quote_sqlite_ident(&table_name)
                )
            };
            let exact_row_count = guard
                .query_row(&format!("SELECT COUNT(*) FROM {qualified}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .ok()
                .and_then(|v| u64::try_from(v).ok());

            let data_size_bytes = guard
                .query_row(
                    "SELECT COALESCE(SUM(pgsize), 0) FROM dbstat WHERE name = ?1",
                    [&table_name],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
                .and_then(|v| u64::try_from(v).ok())
                .filter(|&v| v > 0);

            let index_size_bytes = guard
                .query_row(
                    &format!(
                        "SELECT COALESCE(SUM(pgsize), 0) FROM dbstat \
                         WHERE name IN (SELECT name FROM {master_table} WHERE type = 'index' AND tbl_name = ?1)"
                    ),
                    [&table_name],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
                .and_then(|v| u64::try_from(v).ok())
                .filter(|&v| v > 0);

            let total_size_bytes = match (data_size_bytes, index_size_bytes) {
                (Some(d), Some(i)) => Some(d.saturating_add(i)),
                (Some(d), None) => Some(d),
                (None, Some(i)) => Some(i),
                (None, None) => None,
            };

            Ok(TableInfoSummary {
                table_name,
                namespace: Some(schema_name),
                table_type,
                exact_row_count,
                data_size_bytes,
                index_size_bytes,
                total_size_bytes,
                engine_name: Some("SQLite".to_string()),
                collation: None,
                comment: None,
                parent_table: None,
                ddl,
            })
        })
        .await
        .map_err(|e| CairnError::internal(format!("sqlite get_table_info task failed: {e}")))?
    }
}
