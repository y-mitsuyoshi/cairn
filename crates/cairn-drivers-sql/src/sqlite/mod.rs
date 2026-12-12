//! SQLite driver implementing `DataSourceDriver` and `RelationalDriver`.

pub mod arrow_bridge;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cairn_core::{
    default_spill_dir, CairnError, CairnResult, ColumnMeta, DataSourceDriver, EngineId,
    ExecutionContext, ForeignKeyMeta, HealthStatus, IndexMeta, Paradigm, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SqlDialect, TableMeta,
};
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::sqlite::arrow_bridge::{map_sqlite_error, stream_statement_to_arrow_cancellable};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const INTERRUPT_RETRY_INTERVAL: Duration = Duration::from_millis(5);

type ActiveRequests = HashMap<Uuid, (Arc<InterruptHandle>, CancellationToken)>;

/// Pure-Rust / bundled SQLite driver supporting true Read-Only open flags,
/// interrupt-based cancellation, schema introspection, and Arrow IPC spilling.
pub struct SqliteDriver {
    conn: Arc<Mutex<Connection>>,
    interrupt_handle: Arc<InterruptHandle>,
    active_requests: Arc<Mutex<ActiveRequests>>,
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
            spill_dir: spill_dir.unwrap_or_else(default_spill_dir),
            opened_read_only,
            read_only: Arc::new(AtomicBool::new(read_only)),
        })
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
        self.interrupt_handle.interrupt();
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

        let request_id = ctx.request_id;
        let conn = Arc::clone(&self.conn);
        let interrupt = Arc::clone(&self.interrupt_handle);
        let active_requests = Arc::clone(&self.active_requests);
        let spill_dir = self.spill_dir.clone();
        let sql_owned = sql.to_string();
        let request_cancel = ctx.cancel.child_token();

        {
            let mut active = active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.insert(request_id, (Arc::clone(&interrupt), request_cancel.clone()));
        }

        // Watch per-request CancellationToken and re-issue sqlite3_interrupt() until the
        // blocking task finishes so cancellation before `sqlite3_step` never gets lost.
        let watcher_interrupt = Arc::clone(&interrupt);
        let watcher_done = CancellationToken::new();
        let watcher_done_child = watcher_done.clone();
        let watcher_cancel = request_cancel.clone();
        let watcher_handle = tokio::spawn(async move {
            tokio::select! {
                () = watcher_cancel.cancelled() => {
                    loop {
                        watcher_interrupt.interrupt();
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
            if blocking_cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }

            let mut stmt = guard.prepare(&sql_owned).map_err(map_sqlite_error)?;
            if blocking_cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }

            if stmt.column_count() > 0 {
                let (handle, columns) =
                    stream_statement_to_arrow_cancellable(&mut stmt, &spill_dir, &blocking_cancel)?;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                })
            } else {
                let affected = stmt.execute([]).map_err(map_sqlite_error)?;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RelationalExecutionOutcome::Affected {
                    rows_affected: affected as u64,
                    elapsed_ms,
                })
            }
        })
        .await;

        watcher_done.cancel();
        let _ = watcher_handle.await;

        if let Ok(mut active) = active_requests.lock() {
            active.remove(&request_id);
        }

        exec_res.map_err(|e| CairnError::internal(format!("sqlite execute task failed: {e}")))?
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let entry = {
            let active = self
                .active_requests
                .lock()
                .map_err(|_| CairnError::internal("active requests mutex poisoned"))?;
            active.get(&request_id).cloned()
        };
        if let Some((ih, token)) = entry {
            token.cancel();
            ih.interrupt();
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
}
