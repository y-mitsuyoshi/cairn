//! Tauri v2 IPC command handlers and testable service implementations.

use std::sync::Arc;

use cairn_core::{
    split_statements, AuditOutcome, CairnError, CairnResult, DataSourceDriver, EngineId,
    EnvironmentTag, ExecutionContext, ExecutionIntent, HealthStatus, PolicyDecision,
    QueryResultMeta, RedactedAuditEvent, RelationalExecutionOutcome, RelationalSchema, SqlDialect,
};
use cairn_drivers_sql::SqliteDriver;
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::state::{ActiveConnection, AppState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    pub message: String,
}

impl From<CairnError> for IpcError {
    fn from(err: CairnError) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSqliteRequest {
    /// File path to SQLite DB, or `":memory:"` / omitted for an in-memory database.
    pub file_path: Option<String>,
    pub environment: Option<EnvironmentTag>,
    pub read_only: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectResponse {
    pub connection_id: Uuid,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub health: HealthStatus,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteSqlRequest {
    pub connection_id: Uuid,
    pub sql: String,
    pub confirmed_dangerous: Option<bool>,
    pub request_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteSqlResponse {
    pub request_id: Uuid,
    pub result: QueryResultMeta,
}

pub async fn connect_sqlite_impl(
    state: &AppState,
    req: ConnectSqliteRequest,
) -> CairnResult<ConnectResponse> {
    let environment = req.environment.unwrap_or(EnvironmentTag::Development);
    let read_only = req.read_only.unwrap_or(false);
    let spill_dir = Some(state.spill_dir.clone());

    let driver = match req.file_path.as_deref().map(str::trim) {
        None | Some("") | Some(":memory:") => SqliteDriver::open_in_memory(read_only, spill_dir)?,
        Some(path) => SqliteDriver::open_file(path, read_only, spill_dir)?,
    };

    let connection_id = Uuid::new_v4();
    let ctx = ExecutionContext::new(connection_id, environment, read_only);
    let health = driver.ping(&ctx).await?;

    let arc_driver: Arc<dyn DataSourceDriver> = Arc::new(driver);
    let mut conns = state.connections.write().await;
    conns.insert(
        connection_id,
        ActiveConnection {
            profile_id: connection_id,
            environment,
            read_only,
            driver: arc_driver,
        },
    );

    Ok(ConnectResponse {
        connection_id,
        engine: EngineId::Sqlite,
        environment,
        read_only,
        health,
    })
}

pub async fn disconnect_source_impl(state: &AppState, connection_id: Uuid) -> CairnResult<()> {
    let removed = {
        let mut conns = state.connections.write().await;
        conns.remove(&connection_id)
    };
    if let Some(conn) = removed {
        conn.driver.disconnect().await?;
    }
    Ok(())
}

pub async fn introspect_sqlite_impl(
    state: &AppState,
    connection_id: Uuid,
) -> CairnResult<RelationalSchema> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };

    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    rel.introspect_schema(&ctx).await
}

pub async fn execute_sql_impl(
    state: &AppState,
    req: ExecuteSqlRequest,
) -> CairnResult<ExecuteSqlResponse> {
    let (driver, profile_id, environment, read_only) = {
        let conns = state.connections.read().await;
        let conn = conns
            .get(&req.connection_id)
            .ok_or_else(|| CairnError::not_found("connection not found"))?;
        (
            Arc::clone(&conn.driver),
            conn.profile_id,
            conn.environment,
            conn.read_only,
        )
    };

    let rel = driver
        .relational()
        .ok_or_else(|| CairnError::invalid_input("driver does not support relational paradigm"))?;
    let engine = driver.engine_id();
    let dialect: SqlDialect = rel.dialect();

    let statements = split_statements(&req.sql, dialect);
    if statements.is_empty() {
        return Err(CairnError::invalid_input(
            "SQL input contains no executable statements",
        ));
    }

    let request_id = req.request_id.unwrap_or_else(Uuid::new_v4);
    let cancel_token = CancellationToken::new();
    let mut ctx = ExecutionContext::new(profile_id, environment, read_only)
        .with_confirmed_dangerous(req.confirmed_dangerous.unwrap_or(false))
        .with_cancellation_token(cancel_token.clone());
    ctx.request_id = request_id;

    let decision = state
        .policy
        .evaluate(&ExecutionIntent::RelationalSql {
            context: ctx.clone(),
            engine,
            sql: req.sql.clone(),
            statements: statements.clone(),
        })
        .await?;

    match decision {
        PolicyDecision::Allow => {}
        PolicyDecision::Deny { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::Denied,
                    0,
                    None,
                    Some("POLICY_DENIED".to_string()),
                ))
                .await;
            return Err(if read_only {
                CairnError::read_only_violation(reason)
            } else {
                CairnError::policy_denied(reason)
            });
        }
        PolicyDecision::RequireConfirmation { reason } => {
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::ConfirmationRequired,
                    0,
                    None,
                    Some("CONFIRMATION_REQUIRED".to_string()),
                ))
                .await;
            return Err(CairnError::confirmation_required(reason));
        }
    }

    {
        let mut cancels = state.active_cancels.write().await;
        cancels.insert(request_id, cancel_token);
    }

    let mut last_meta: Option<QueryResultMeta> = None;
    let mut total_elapsed_ms: u64 = 0;

    let exec_result: CairnResult<QueryResultMeta> = async {
        for stmt in &statements {
            let outcome = rel.execute_query(&ctx, &stmt.raw_slice).await?;
            match outcome {
                RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                } => {
                    total_elapsed_ms = total_elapsed_ms.saturating_add(elapsed_ms);
                    let session_id = handle.session_id;
                    let total_rows = handle.total_rows;
                    let mut sessions = state.result_sessions.write().await;
                    sessions.insert(session_id, Arc::new(handle));
                    last_meta = Some(QueryResultMeta {
                        session_id: Some(session_id),
                        columns,
                        total_rows,
                        rows_affected: None,
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: true,
                    });
                }
                RelationalExecutionOutcome::Affected {
                    rows_affected,
                    elapsed_ms,
                } => {
                    total_elapsed_ms = total_elapsed_ms.saturating_add(elapsed_ms);
                    last_meta = Some(QueryResultMeta {
                        session_id: None,
                        columns: Vec::new(),
                        total_rows: 0,
                        rows_affected: Some(rows_affected),
                        elapsed_ms: total_elapsed_ms,
                        is_result_set: false,
                    });
                }
            }
        }
        last_meta.ok_or_else(|| CairnError::internal("no statement produced a result"))
    }
    .await;

    {
        let mut cancels = state.active_cancels.write().await;
        cancels.remove(&request_id);
    }

    match exec_result {
        Ok(meta) => {
            let rows_for_audit = if meta.is_result_set {
                Some(meta.total_rows)
            } else {
                meta.rows_affected
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    AuditOutcome::Succeeded,
                    meta.elapsed_ms,
                    rows_for_audit,
                    None,
                ))
                .await;
            let _ = state.store.history().record(
                profile_id,
                engine,
                environment,
                &req.sql,
                "succeeded",
                meta.elapsed_ms,
                rows_for_audit,
            );
            Ok(ExecuteSqlResponse {
                request_id,
                result: meta,
            })
        }
        Err(err) => {
            let audit_outcome = if matches!(err, CairnError::Cancelled) {
                AuditOutcome::Cancelled
            } else {
                AuditOutcome::Failed
            };
            let _ = state
                .audit
                .record(RedactedAuditEvent::new(
                    &ctx,
                    engine,
                    &req.sql,
                    audit_outcome,
                    total_elapsed_ms,
                    None,
                    Some(err.code().to_string()),
                ))
                .await;
            Err(err)
        }
    }
}

pub async fn fetch_arrow_page_impl(
    state: &AppState,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> CairnResult<Vec<u8>> {
    let handle = {
        let sessions = state.result_sessions.read().await;
        sessions
            .get(&session_id)
            .cloned()
            .ok_or_else(|| CairnError::not_found("result session not found"))?
    };

    tokio::task::spawn_blocking(move || handle.read_slice_ipc(offset, limit))
        .await
        .map_err(|e| CairnError::internal(format!("arrow slice read task failed: {e}")))?
}

pub async fn cancel_query_impl(state: &AppState, request_id: Uuid) -> CairnResult<()> {
    let token = {
        let cancels = state.active_cancels.read().await;
        cancels.get(&request_id).cloned()
    };
    if let Some(tok) = token {
        tok.cancel();
    }
    Ok(())
}

pub async fn close_result_session_impl(state: &AppState, session_id: Uuid) -> CairnResult<()> {
    let mut sessions = state.result_sessions.write().await;
    // Dropping the last Arc<ArrowPageHandle> triggers RAII removal of the 0600 spill file.
    sessions.remove(&session_id);
    Ok(())
}

#[tauri::command]
pub async fn connect_sqlite(
    state: State<'_, AppState>,
    req: ConnectSqliteRequest,
) -> Result<ConnectResponse, IpcError> {
    connect_sqlite_impl(&state, req).await.map_err(Into::into)
}

#[tauri::command]
pub async fn disconnect_source(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<(), IpcError> {
    disconnect_source_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn introspect_sqlite(
    state: State<'_, AppState>,
    connection_id: Uuid,
) -> Result<RelationalSchema, IpcError> {
    introspect_sqlite_impl(&state, connection_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn execute_sql(
    state: State<'_, AppState>,
    req: ExecuteSqlRequest,
) -> Result<ExecuteSqlResponse, IpcError> {
    execute_sql_impl(&state, req).await.map_err(Into::into)
}

/// Binary IPC command returning raw Apache Arrow IPC stream bytes directly via `tauri::ipc::Response`.
#[tauri::command]
pub async fn fetch_arrow_page(
    state: State<'_, AppState>,
    session_id: Uuid,
    offset: u64,
    limit: usize,
) -> Result<tauri::ipc::Response, IpcError> {
    let bytes = fetch_arrow_page_impl(&state, session_id, offset, limit)
        .await
        .map_err(IpcError::from)?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn cancel_query(state: State<'_, AppState>, request_id: Uuid) -> Result<(), IpcError> {
    cancel_query_impl(&state, request_id)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn close_result_session(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<(), IpcError> {
    close_result_session_impl(&state, session_id)
        .await
        .map_err(Into::into)
}
