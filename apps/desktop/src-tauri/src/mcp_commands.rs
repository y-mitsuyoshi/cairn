//! Tauri v2 IPC commands and lifecycle management for `cairn`'s built-in
//! open-standard Model Context Protocol (MCP) server (`stdio` and `127.0.0.1` Streamable HTTP).
//!
//! Security invariants:
//! - Strictly Read-Only enforced (`readOnlyEnforced: true` always).
//! - Streamable HTTP binds strictly to `127.0.0.1:<port>` (never `0.0.0.0`).
//! - Ephemeral Bearer tokens live strictly in RAM (`SecretString`), are zeroized on stop,
//!   and are NEVER persisted to `cairn.sqlite` (`cairn-store`).
//! - Production profiles remain excluded unless explicitly opted in AND allowlisted.

use std::sync::{Arc, RwLock as StdRwLock};

use cairn_core::{CairnError, CairnResult, SecretString};
use cairn_mcp::{
    generate_bearer_token, mask_bearer_token, start_http_server, McpAccessConfig, McpAuditEntry,
    McpAuditLog, McpHttpServerConfig, McpHttpServerHandle, McpServer, StoreDriverResolver,
};
use cairn_store::{
    McpSettings, DEFAULT_MCP_MAX_ROWS, DEFAULT_MCP_PORT, MAX_MCP_MAX_ROWS, MIN_MCP_MAX_ROWS,
    MIN_MCP_PORT,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::{run_store_blocking, IpcError};
use crate::state::AppState;

/// In-memory runtime state for the optional `127.0.0.1` Streamable HTTP MCP server.
pub struct McpRuntimeState {
    pub handle: Option<McpHttpServerHandle>,
    pub bound_port: Option<u16>,
    pub bearer_token: Arc<StdRwLock<Option<SecretString>>>,
    pub access_config: Arc<StdRwLock<McpAccessConfig>>,
    pub audit_log: McpAuditLog,
}

impl McpRuntimeState {
    pub fn from_settings(settings: &McpSettings) -> Self {
        Self {
            handle: None,
            bound_port: None,
            bearer_token: Arc::new(StdRwLock::new(None)),
            access_config: Arc::new(StdRwLock::new(mcp_settings_to_access_config(settings))),
            audit_log: McpAuditLog::new(),
        }
    }

    pub fn current_token_masked(&self) -> (bool, Option<String>) {
        match self.bearer_token.read() {
            Ok(guard) => match guard.as_ref() {
                Some(tok) => (true, Some(mask_bearer_token(tok))),
                None => (false, None),
            },
            Err(_) => (false, None),
        }
    }

    pub fn clear_token(&self) {
        if let Ok(mut guard) = self.bearer_token.write() {
            *guard = None;
        }
    }
}

impl Drop for McpRuntimeState {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.cancel.cancel();
        }
        self.clear_token();
    }
}

/// Convert persisted non-secret `McpSettings` into engine-enforced `McpAccessConfig`.
pub fn mcp_settings_to_access_config(settings: &McpSettings) -> McpAccessConfig {
    McpAccessConfig {
        read_only_enforced: true,
        allowed_profile_ids: settings.allowed_profile_ids.clone(),
        allow_all_non_prod: false,
        include_production_profiles: settings.include_production_profiles,
        max_rows: settings.max_rows.clamp(MIN_MCP_MAX_ROWS, MAX_MCP_MAX_ROWS),
        query_timeout_ms: cairn_mcp::DEFAULT_MCP_QUERY_TIMEOUT_MS,
    }
    .normalized()
}

/// Non-secret MCP configuration update payload accepted by `start_mcp_http_server`
/// and `update_mcp_config`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfigUpdateRequest {
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub allowed_profile_ids: Option<Vec<String>>,
    #[serde(default)]
    pub include_production_profiles: Option<bool>,
    #[serde(default)]
    pub max_rows: Option<u32>,
}

/// Complete non-secret MCP status snapshot returned to the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatusResponse {
    pub running: bool,
    pub port: u16,
    pub endpoint_url: String,
    pub read_only_enforced: bool,
    pub allowed_profile_ids: Vec<String>,
    pub include_production_profiles: bool,
    pub max_rows: u32,
    pub binary_path: String,
    pub token_masked: Option<String>,
    pub has_token: bool,
    pub audit_log: Vec<McpAuditEntry>,
}

/// Response returned when starting the HTTP server or rotating the ephemeral Bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStartResponse {
    pub status: McpStatusResponse,
    pub bearer_token: String,
}

/// Vendor-agnostic MCP client configuration snippets for `stdio`, CLI, and Streamable HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClientConfigs {
    pub binary_path: String,
    pub standard_json_config: String,
    pub cli_command: String,
    pub streamable_http_config: String,
}

/// Resolve the current `cairn` executable path for MCP client configuration snippets.
pub fn resolve_cairn_binary_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "cairn".to_string())
}

fn format_cli_command(binary_path: &str) -> String {
    if binary_path.contains(' ') {
        format!("\"{binary_path}\" --mcp-stdio")
    } else {
        format!("{binary_path} --mcp-stdio")
    }
}

async fn load_persisted_mcp_settings(state: &AppState) -> CairnResult<McpSettings> {
    let settings = run_store_blocking(state.store.clone(), |s| s.settings().get()).await?;
    Ok(settings.mcp)
}

async fn persist_mcp_settings(state: &AppState, mcp: McpSettings) -> CairnResult<McpSettings> {
    run_store_blocking(state.store.clone(), move |s| {
        let mut app_settings = s.settings().get()?;
        app_settings.mcp = mcp;
        s.settings().set(&app_settings)?;
        Ok(s.settings().get()?.mcp)
    })
    .await
}

fn build_status_response(runtime: &McpRuntimeState, settings: &McpSettings) -> McpStatusResponse {
    let running = runtime.handle.is_some();
    let effective_port = runtime.bound_port.unwrap_or(settings.port);
    let (has_token, token_masked) = runtime.current_token_masked();
    McpStatusResponse {
        running,
        port: effective_port,
        endpoint_url: format!("http://127.0.0.1:{effective_port}/mcp"),
        read_only_enforced: true,
        allowed_profile_ids: settings.allowed_profile_ids.clone(),
        include_production_profiles: settings.include_production_profiles,
        max_rows: settings.max_rows.clamp(MIN_MCP_MAX_ROWS, MAX_MCP_MAX_ROWS),
        binary_path: resolve_cairn_binary_path(),
        token_masked,
        has_token,
        audit_log: runtime.audit_log.snapshot(),
    }
}

fn merge_mcp_settings(
    current: &McpSettings,
    request: &McpConfigUpdateRequest,
    allow_ephemeral_port_zero: bool,
) -> CairnResult<(McpSettings, u16)> {
    let mut updated = current.clone();
    let bind_port = match request.port {
        Some(0) if allow_ephemeral_port_zero => 0,
        Some(port) => {
            if port < MIN_MCP_PORT {
                return Err(CairnError::invalid_input(format!(
                    "MCP HTTP port must be in range {MIN_MCP_PORT}..=65535"
                )));
            }
            updated.port = port;
            port
        }
        None => updated.port.max(MIN_MCP_PORT),
    };

    if let Some(ids) = &request.allowed_profile_ids {
        updated.allowed_profile_ids = ids.clone();
    }
    if let Some(include_prod) = request.include_production_profiles {
        updated.include_production_profiles = include_prod;
    }
    if let Some(max_rows) = request.max_rows {
        updated.max_rows = max_rows.clamp(MIN_MCP_MAX_ROWS, MAX_MCP_MAX_ROWS);
    } else if updated.max_rows == 0 {
        updated.max_rows = DEFAULT_MCP_MAX_ROWS;
    }

    if updated.port < MIN_MCP_PORT {
        updated.port = DEFAULT_MCP_PORT;
    }

    Ok((updated, bind_port))
}

/// Service implementation for `get_mcp_status`.
pub async fn get_mcp_status_impl(state: &AppState) -> CairnResult<McpStatusResponse> {
    let settings = load_persisted_mcp_settings(state).await?;
    let runtime = state.mcp_runtime.lock().await;
    Ok(build_status_response(&runtime, &settings))
}

/// Service implementation for `update_mcp_config`.
///
/// Persists ONLY non-secret MCP settings in `cairn-store` and refreshes the live server's
/// `McpAccessConfig` immediately. NEVER persists any Bearer token.
pub async fn update_mcp_config_impl(
    state: &AppState,
    request: McpConfigUpdateRequest,
) -> CairnResult<McpStatusResponse> {
    let current = load_persisted_mcp_settings(state).await?;
    let (merged, _bind_port) = merge_mcp_settings(&current, &request, false)?;
    let saved = persist_mcp_settings(state, merged).await?;

    let runtime = state.mcp_runtime.lock().await;
    if let Ok(mut guard) = runtime.access_config.write() {
        *guard = mcp_settings_to_access_config(&saved);
    }
    Ok(build_status_response(&runtime, &saved))
}

/// Service implementation for `start_mcp_http_server`.
///
/// Binds strictly to `127.0.0.1:<port>`, generates a fresh CSPRNG 32-byte hex Bearer token
/// held strictly in RAM (`SecretString`), and returns `{ status, bearerToken }`.
pub async fn start_mcp_http_server_impl(
    state: &AppState,
    request: Option<McpConfigUpdateRequest>,
) -> CairnResult<McpStartResponse> {
    let req = request.unwrap_or_default();
    let current = load_persisted_mcp_settings(state).await?;
    let (merged, bind_port) = merge_mcp_settings(&current, &req, true)?;
    let saved = persist_mcp_settings(state, merged).await?;

    let mut runtime = state.mcp_runtime.lock().await;

    // Cleanly stop any previously running server before rebinding.
    if let Some(existing) = runtime.handle.take() {
        existing.shutdown().await;
        runtime.bound_port = None;
    }

    let next_access = mcp_settings_to_access_config(&saved);
    if let Ok(mut guard) = runtime.access_config.write() {
        *guard = next_access;
    }

    let fresh_token = generate_bearer_token()?;
    let raw_token_copy = fresh_token.expose().to_string();
    if let Ok(mut guard) = runtime.bearer_token.write() {
        *guard = Some(fresh_token);
    }

    let resolver = Arc::new(StoreDriverResolver::new(
        Arc::clone(&state.credentials),
        state.spill_dir.clone(),
    ));
    let mcp_server = Arc::new(McpServer::with_shared(
        state.store.clone(),
        resolver,
        Arc::clone(&state.policy),
        Arc::clone(&runtime.access_config),
        runtime.audit_log.clone(),
    ));

    let handle = match start_http_server(
        mcp_server,
        McpHttpServerConfig {
            port: bind_port,
            bearer_token: Arc::clone(&runtime.bearer_token),
        },
    )
    .await
    {
        Ok(h) => h,
        Err(err) => {
            // Clear token if bind fails so no orphaned secret remains in memory.
            runtime.clear_token();
            return Err(err);
        }
    };

    runtime.bound_port = Some(handle.bound_addr.port());
    runtime.handle = Some(handle);

    let status = build_status_response(&runtime, &saved);
    Ok(McpStartResponse {
        status,
        bearer_token: raw_token_copy,
    })
}

/// Service implementation for `stop_mcp_http_server`.
///
/// Cancels the loopback HTTP listener cleanly and drops/zeroizes the ephemeral Bearer token.
pub async fn stop_mcp_http_server_impl(state: &AppState) -> CairnResult<McpStatusResponse> {
    let settings = load_persisted_mcp_settings(state).await?;
    let mut runtime = state.mcp_runtime.lock().await;
    if let Some(existing) = runtime.handle.take() {
        existing.shutdown().await;
    }
    runtime.bound_port = None;
    runtime.clear_token();
    Ok(build_status_response(&runtime, &settings))
}

/// Service implementation for `regenerate_mcp_token`.
///
/// Atomically replaces the in-memory Bearer token for a running HTTP MCP server so the
/// previous token immediately fails with `401 Unauthorized`.
pub async fn regenerate_mcp_token_impl(state: &AppState) -> CairnResult<McpStartResponse> {
    let settings = load_persisted_mcp_settings(state).await?;
    let runtime = state.mcp_runtime.lock().await;
    if runtime.handle.is_none() {
        return Err(CairnError::invalid_input(
            "MCP HTTP server is not running; start the server before rotating the Bearer token",
        ));
    }

    let fresh_token = generate_bearer_token()?;
    let raw_token_copy = fresh_token.expose().to_string();
    if let Ok(mut guard) = runtime.bearer_token.write() {
        *guard = Some(fresh_token);
    }

    let status = build_status_response(&runtime, &settings);
    Ok(McpStartResponse {
        status,
        bearer_token: raw_token_copy,
    })
}

/// Service implementation for `get_mcp_client_configs`.
///
/// Emits open-standard, vendor-agnostic MCP configuration snippets for `stdio`, CLI,
/// and Streamable HTTP clients without embedding raw secret tokens.
pub async fn get_mcp_client_configs_impl(state: &AppState) -> CairnResult<McpClientConfigs> {
    let settings = load_persisted_mcp_settings(state).await?;
    let runtime = state.mcp_runtime.lock().await;
    let effective_port = runtime.bound_port.unwrap_or(settings.port);
    let binary_path = resolve_cairn_binary_path();
    let cli_command = format_cli_command(&binary_path);

    let standard_json = serde_json::json!({
        "mcpServers": {
            "cairn": {
                "command": binary_path,
                "args": ["--mcp-stdio"]
            }
        }
    });
    let standard_json_config =
        serde_json::to_string_pretty(&standard_json).unwrap_or_else(|_| "{}".to_string());

    let http_json = serde_json::json!({
        "mcpServers": {
            "cairn": {
                "type": "streamable-http",
                "url": format!("http://127.0.0.1:{effective_port}/mcp"),
                "headers": {
                    "Authorization": "Bearer <CAIRN_MCP_BEARER_TOKEN>"
                }
            }
        }
    });
    let streamable_http_config =
        serde_json::to_string_pretty(&http_json).unwrap_or_else(|_| "{}".to_string());

    Ok(McpClientConfigs {
        binary_path,
        standard_json_config,
        cli_command,
        streamable_http_config,
    })
}

#[tauri::command]
pub async fn get_mcp_status(state: State<'_, AppState>) -> Result<McpStatusResponse, IpcError> {
    get_mcp_status_impl(&state).await.map_err(IpcError::from)
}

#[tauri::command]
pub async fn start_mcp_http_server(
    state: State<'_, AppState>,
    request: Option<McpConfigUpdateRequest>,
) -> Result<McpStartResponse, IpcError> {
    start_mcp_http_server_impl(&state, request)
        .await
        .map_err(IpcError::from)
}

#[tauri::command]
pub async fn stop_mcp_http_server(
    state: State<'_, AppState>,
) -> Result<McpStatusResponse, IpcError> {
    stop_mcp_http_server_impl(&state)
        .await
        .map_err(IpcError::from)
}

#[tauri::command]
pub async fn regenerate_mcp_token(
    state: State<'_, AppState>,
) -> Result<McpStartResponse, IpcError> {
    regenerate_mcp_token_impl(&state)
        .await
        .map_err(IpcError::from)
}

#[tauri::command]
pub async fn update_mcp_config(
    state: State<'_, AppState>,
    request: McpConfigUpdateRequest,
) -> Result<McpStatusResponse, IpcError> {
    update_mcp_config_impl(&state, request)
        .await
        .map_err(IpcError::from)
}

#[tauri::command]
pub async fn get_mcp_client_configs(
    state: State<'_, AppState>,
) -> Result<McpClientConfigs, IpcError> {
    get_mcp_client_configs_impl(&state)
        .await
        .map_err(IpcError::from)
}
