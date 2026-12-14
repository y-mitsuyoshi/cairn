//! Core open-standard MCP JSON-RPC 2.0 server engine with strict Read-Only enforcement,
//! Production profile gating, bounded output size, timeouts, and redacted audit logging.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use cairn_core::{
    diff_schemas, format_sql_literal, lex_sql, split_statements, CairnError, CairnResult,
    ConnectionConfig, CredentialProvider, DataSourceDriver, EngineId, ExecutionContext,
    ExecutionIntent, ExplainPlanResult, PolicyDecision, PreExecutionPolicy, Redactor,
    RelationalDriver, RelationalExecutionOutcome, RelationalSchema, SchemaDiffOptions, SqlDialect,
    SqlTokenKind, StatementKind,
};
use cairn_drivers_sql::strip_leading_explain_prefix;
use cairn_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::driver_bridge::{McpDriverResolver, StoreDriverResolver};
use crate::protocol::{
    builtin_prompts, builtin_tools, negotiate_protocol_version, JsonRpcRequest, JsonRpcResponse,
    McpResourceDefinition, JSONRPC_INTERNAL_ERROR, JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST,
    JSONRPC_METHOD_NOT_FOUND, JSONRPC_PARSE_ERROR, MCP_ACCESS_DENIED_ERROR, MCP_SERVER_NAME,
    MCP_SERVER_VERSION,
};
use crate::{McpAccessConfig, McpAuditLog, McpAuditStatus, McpProfileSummary};

/// Hard maximum rows returned by `run_read_only_query`.
pub const HARD_MAX_ROWS: u32 = 500;

/// Hard maximum query timeout in milliseconds (`60s`).
pub const HARD_MAX_TIMEOUT_MS: u64 = 60_000;

/// Maximum serialized output payload size in bytes (`128 KiB`).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 128 * 1024;

const MAX_SQL_INPUT_BYTES: usize = 64 * 1024;
const MAX_DB_OBJECTS_PER_KIND: usize = 200;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_DB_OBJECT_DEFINITION_CHARS: usize = 8 * 1024;
const MAX_CELL_PREVIEW_CHARS: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpDbObjectKind {
    View,
    Function,
    Procedure,
    Trigger,
    Sequence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDbObjectSummary {
    pub kind: McpDbObjectKind,
    pub schema: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDbObjectsResult {
    pub views: Vec<McpDbObjectSummary>,
    pub routines: Vec<McpDbObjectSummary>,
    pub triggers: Vec<McpDbObjectSummary>,
    pub sequences: Vec<McpDbObjectSummary>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSchemaSearchMatch {
    pub kind: String,
    pub namespace: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

enum ToolCallFailure {
    Denied(String),
    InvalidParams(String),
    Error(String),
}

/// Core open-standard MCP server handling JSON-RPC 2.0 requests over `stdio` or Streamable HTTP.
pub struct McpServer {
    store: Store,
    driver_resolver: Arc<dyn McpDriverResolver>,
    policy: Arc<dyn PreExecutionPolicy>,
    config: Arc<RwLock<McpAccessConfig>>,
    audit: McpAuditLog,
}

impl McpServer {
    /// Construct a new `McpServer` backed by `cairn-store`, `CredentialProvider`, and `PreExecutionPolicy`.
    pub fn new(
        store: Store,
        credentials: Arc<dyn CredentialProvider>,
        policy: Arc<dyn PreExecutionPolicy>,
        config: McpAccessConfig,
        spill_dir: PathBuf,
    ) -> Self {
        let resolver =
            Arc::new(StoreDriverResolver::new(credentials, spill_dir).with_store(store.clone()));
        Self::with_shared(
            store,
            resolver,
            policy,
            Arc::new(RwLock::new(config.normalized())),
            McpAuditLog::new(),
        )
    }

    /// Construct a new `McpServer` sharing live `McpAccessConfig` and `McpAuditLog` state
    /// with a host application (such as the Tauri desktop host).
    pub fn with_shared(
        store: Store,
        driver_resolver: Arc<dyn McpDriverResolver>,
        policy: Arc<dyn PreExecutionPolicy>,
        config: Arc<RwLock<McpAccessConfig>>,
        audit: McpAuditLog,
    ) -> Self {
        Self {
            store,
            driver_resolver,
            policy,
            config,
            audit,
        }
    }

    pub fn config(&self) -> McpAccessConfig {
        match self.config.read() {
            Ok(guard) => guard.normalized(),
            Err(_) => McpAccessConfig::default(),
        }
    }

    pub fn update_config(&self, next: McpAccessConfig) {
        if let Ok(mut guard) = self.config.write() {
            *guard = next.normalized();
        }
    }

    pub fn audit_log(&self) -> McpAuditLog {
        self.audit.clone()
    }

    /// Parse and handle a single JSON-RPC 2.0 payload string.
    ///
    /// Returns `None` for valid JSON-RPC notifications (requests with no `id`).
    pub async fn handle_json_str(&self, raw: &str) -> Option<JsonRpcResponse> {
        let req: JsonRpcRequest = match serde_json::from_str(raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                let msg = Redactor::redact(&format!("Invalid JSON-RPC payload: {err}"));
                self.audit
                    .record("parse_error", None, None, McpAuditStatus::Error, 0, &msg);
                return Some(JsonRpcResponse::err(Value::Null, JSONRPC_PARSE_ERROR, msg));
            }
        };
        self.handle_request(req).await
    }

    /// Dispatch a parsed JSON-RPC 2.0 request or notification.
    pub async fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let started = Instant::now();
        let is_notification = req.id.is_none();
        let id = req.id.clone().unwrap_or(Value::Null);

        if req.jsonrpc != "2.0" {
            let msg = "Unsupported jsonrpc version; expected \"2.0\"";
            self.audit.record(
                &req.method,
                None,
                None,
                McpAuditStatus::Error,
                elapsed_ms(started),
                msg,
            );
            return if is_notification {
                None
            } else {
                Some(JsonRpcResponse::err(id, JSONRPC_INVALID_REQUEST, msg))
            };
        }

        // Standard MCP notifications carry no `id` and expect no JSON-RPC response.
        if req.method == "notifications/initialized" || req.method.starts_with("notifications/") {
            return if is_notification {
                None
            } else {
                Some(JsonRpcResponse::ok(id, json!({})))
            };
        }

        let response = match req.method.as_str() {
            "initialize" => self.handle_initialize(id, req.params, started),
            "ping" => {
                self.audit.record(
                    "ping",
                    None,
                    None,
                    McpAuditStatus::Ok,
                    elapsed_ms(started),
                    "pong",
                );
                JsonRpcResponse::ok(id, json!({}))
            }
            "tools/list" => {
                let tools = builtin_tools();
                self.audit.record(
                    "tools/list",
                    None,
                    None,
                    McpAuditStatus::Ok,
                    elapsed_ms(started),
                    &format!("Listed {} read-only tools", tools.len()),
                );
                JsonRpcResponse::ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tools_call(id, req.params, started).await,
            "resources/list" => self.handle_resources_list(id, started).await,
            "resources/read" => self.handle_resources_read(id, req.params, started).await,
            "prompts/list" => {
                let prompts = builtin_prompts();
                self.audit.record(
                    "prompts/list",
                    None,
                    None,
                    McpAuditStatus::Ok,
                    elapsed_ms(started),
                    &format!("Listed {} prompts", prompts.len()),
                );
                JsonRpcResponse::ok(id, json!({ "prompts": prompts }))
            }
            "prompts/get" => self.handle_prompts_get(id, req.params, started).await,
            other => {
                let msg = format!("Method not found: {other}");
                self.audit.record(
                    other,
                    None,
                    None,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &msg,
                );
                JsonRpcResponse::err(id, JSONRPC_METHOD_NOT_FOUND, msg)
            }
        };

        if is_notification {
            None
        } else {
            Some(response)
        }
    }

    fn handle_initialize(
        &self,
        id: Value,
        params: Option<Value>,
        started: Instant,
    ) -> JsonRpcResponse {
        let requested_version = params
            .as_ref()
            .and_then(|p| p.get("protocolVersion"))
            .and_then(Value::as_str);
        let negotiated = negotiate_protocol_version(requested_version);

        self.audit.record(
            "initialize",
            None,
            None,
            McpAuditStatus::Ok,
            elapsed_ms(started),
            &format!("Initialized MCP session (protocol {negotiated})"),
        );

        JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": {},
                    "resources": {},
                    "prompts": {}
                },
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": MCP_SERVER_VERSION
                }
            }),
        )
    }

    async fn handle_resources_list(&self, id: Value, started: Instant) -> JsonRpcResponse {
        let profiles = match self.list_allowed_profiles().await {
            Ok(p) => p,
            Err(err) => {
                let msg = Redactor::redact(&err.to_string());
                self.audit.record(
                    "resources/list",
                    None,
                    None,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &msg,
                );
                return JsonRpcResponse::err(id, JSONRPC_INTERNAL_ERROR, msg);
            }
        };

        let mut resources = Vec::with_capacity(profiles.len() + 1);
        resources.push(McpResourceDefinition {
            uri: "cairn://profiles".to_string(),
            name: "MCP-Allowed Profiles".to_string(),
            description: "Non-secret metadata for database profiles currently allowed for read-only MCP access.".to_string(),
            mime_type: "application/json".to_string(),
        });

        for profile in &profiles {
            resources.push(McpResourceDefinition {
                uri: format!("cairn://profile/{}/schema", profile.profile_id),
                name: format!("{} Schema", Redactor::redact(&profile.name)),
                description: format!(
                    "Read-only relational schema snapshot for {} ({:?}, {}).",
                    Redactor::redact(&profile.name),
                    profile.engine,
                    profile.environment.as_str()
                ),
                mime_type: "application/json".to_string(),
            });
        }

        self.audit.record(
            "resources/list",
            None,
            None,
            McpAuditStatus::Ok,
            elapsed_ms(started),
            &format!("Listed {} resources", resources.len()),
        );
        JsonRpcResponse::ok(id, json!({ "resources": resources }))
    }

    async fn handle_resources_read(
        &self,
        id: Value,
        params: Option<Value>,
        started: Instant,
    ) -> JsonRpcResponse {
        let Some(uri) = params
            .as_ref()
            .and_then(|p| p.get("uri"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return JsonRpcResponse::err(
                id,
                JSONRPC_INVALID_PARAMS,
                "Missing required parameter `uri`",
            );
        };

        if uri == "cairn://profiles" {
            return match self.list_allowed_profiles().await {
                Ok(profiles) => {
                    let summaries: Vec<McpProfileSummary> = profiles
                        .iter()
                        .map(McpProfileSummary::from_config)
                        .collect();
                    let text = serialize_bounded_json(
                        &json!({ "profiles": summaries }),
                        DEFAULT_MAX_OUTPUT_BYTES,
                    );
                    self.audit.record(
                        "resources/read",
                        None,
                        None,
                        McpAuditStatus::Ok,
                        elapsed_ms(started),
                        &format!("Read cairn://profiles ({} profile(s))", summaries.len()),
                    );
                    JsonRpcResponse::ok(
                        id,
                        json!({
                            "contents": [{
                                "uri": uri,
                                "mimeType": "application/json",
                                "text": text
                            }]
                        }),
                    )
                }
                Err(err) => {
                    let msg = Redactor::redact(&err.to_string());
                    self.audit.record(
                        "resources/read",
                        None,
                        None,
                        McpAuditStatus::Error,
                        elapsed_ms(started),
                        &msg,
                    );
                    JsonRpcResponse::err(id, JSONRPC_INTERNAL_ERROR, msg)
                }
            };
        }

        if let Some(rest) = uri.strip_prefix("cairn://profile/") {
            if let Some(raw_profile_id) = rest.strip_suffix("/schema") {
                let profile = match self.resolve_allowed_profile(raw_profile_id).await {
                    Ok(p) => p,
                    Err(ToolCallFailure::Denied(msg)) => {
                        self.audit.record(
                            "resources/read",
                            None,
                            Some(raw_profile_id.to_string()),
                            McpAuditStatus::Denied,
                            elapsed_ms(started),
                            &msg,
                        );
                        return JsonRpcResponse::err(id, MCP_ACCESS_DENIED_ERROR, msg);
                    }
                    Err(ToolCallFailure::InvalidParams(msg)) => {
                        self.audit.record(
                            "resources/read",
                            None,
                            Some(raw_profile_id.to_string()),
                            McpAuditStatus::Error,
                            elapsed_ms(started),
                            &msg,
                        );
                        return JsonRpcResponse::err(id, JSONRPC_INVALID_PARAMS, msg);
                    }
                    Err(ToolCallFailure::Error(msg)) => {
                        self.audit.record(
                            "resources/read",
                            None,
                            Some(raw_profile_id.to_string()),
                            McpAuditStatus::Error,
                            elapsed_ms(started),
                            &msg,
                        );
                        return JsonRpcResponse::err(id, JSONRPC_INTERNAL_ERROR, msg);
                    }
                };

                return match self.introspect_profile_schema(&profile).await {
                    Ok(schema) => {
                        let text = serialize_bounded_json(&json!(schema), DEFAULT_MAX_OUTPUT_BYTES);
                        self.audit.record(
                            "resources/read",
                            None,
                            Some(profile.profile_id.to_string()),
                            McpAuditStatus::Ok,
                            elapsed_ms(started),
                            &format!(
                                "Read schema resource for `{}`",
                                Redactor::redact(&profile.name)
                            ),
                        );
                        JsonRpcResponse::ok(
                            id,
                            json!({
                                "contents": [{
                                    "uri": uri,
                                    "mimeType": "application/json",
                                    "text": text
                                }]
                            }),
                        )
                    }
                    Err(err) => {
                        let msg = Redactor::redact(&err.to_string());
                        self.audit.record(
                            "resources/read",
                            None,
                            Some(profile.profile_id.to_string()),
                            McpAuditStatus::Error,
                            elapsed_ms(started),
                            &msg,
                        );
                        JsonRpcResponse::err(id, JSONRPC_INTERNAL_ERROR, msg)
                    }
                };
            }
        }

        let msg = Redactor::redact(&format!("Unknown resource URI: {uri}"));
        self.audit.record(
            "resources/read",
            None,
            None,
            McpAuditStatus::Error,
            elapsed_ms(started),
            &msg,
        );
        JsonRpcResponse::err(id, JSONRPC_INVALID_PARAMS, msg)
    }

    async fn handle_prompts_get(
        &self,
        id: Value,
        params: Option<Value>,
        started: Instant,
    ) -> JsonRpcResponse {
        let Some(name) = params
            .as_ref()
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return JsonRpcResponse::err(
                id,
                JSONRPC_INVALID_PARAMS,
                "Missing required parameter `name`",
            );
        };
        let args = params
            .as_ref()
            .and_then(|p| p.get("arguments"))
            .and_then(Value::as_object);

        let arg_str = |key: &str| -> Option<String> {
            args.and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Redactor::redact)
        };

        let result = match name {
            "explain_schema" => {
                let profile_hint = arg_str("profile_id")
                    .map(|pid| format!("Focus on profile `{pid}` using `introspect_schema` and `list_db_objects`."))
                    .unwrap_or_else(|| "Call `list_profiles` first, then `introspect_schema` and `list_db_objects` on the target profile.".to_string());
                json!({
                    "description": "Summarize schema structure, relationships, and indexes.",
                    "messages": [{
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": format!(
                                "Inspect the database schema in read-only mode. {profile_hint} \
                                 Summarize core entities, primary/foreign key relationships, existing indexes, \
                                 and any notable views, routines, or triggers without querying sensitive row data."
                            )
                        }
                    }]
                })
            }
            "optimize_query" => {
                let Some(sql) = arg_str("sql") else {
                    return JsonRpcResponse::err(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Prompt `optimize_query` requires argument `sql`",
                    );
                };
                let profile_note = arg_str("profile_id")
                    .map(|pid| {
                        format!("Use `explain_query` and `introspect_schema` on profile `{pid}`.")
                    })
                    .unwrap_or_else(|| {
                        "Use `explain_query` and `introspect_schema` on the target profile."
                            .to_string()
                    });
                json!({
                    "description": "Analyze execution plan and propose safe query optimizations.",
                    "messages": [{
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": format!(
                                "Optimize the following SQL query safely (read-only analysis only). {profile_note}\n\n```sql\n{sql}\n```\n\n\
                                 Identify full table scans, missing indexes, join ordering issues, and suggest rewritten SQL or non-blocking index proposals."
                            )
                        }
                    }]
                })
            }
            "review_migration" => {
                let sql_block = arg_str("sql")
                    .map(|s| format!("\n\nProposed DDL:\n```sql\n{s}\n```"))
                    .unwrap_or_default();
                let diff_hint = match (arg_str("source_profile_id"), arg_str("target_profile_id")) {
                    (Some(src), Some(tgt)) => format!(
                        " First call `diff_schemas` comparing source `{src}` against target `{tgt}`."
                    ),
                    _ => String::new(),
                };
                json!({
                    "description": "Review database migration DDL for safety and rollback risks.",
                    "messages": [{
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": format!(
                                "Review this database schema migration for locking hazards, destructive DROP statements, \
                                 NOT NULL backfills, index build impact, and rollback strategy.{diff_hint}{sql_block}"
                            )
                        }
                    }]
                })
            }
            other => {
                let msg = format!("Unknown prompt: {other}");
                self.audit.record(
                    "prompts/get",
                    None,
                    None,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &msg,
                );
                return JsonRpcResponse::err(id, JSONRPC_INVALID_PARAMS, msg);
            }
        };

        self.audit.record(
            "prompts/get",
            Some(name.to_string()),
            arg_str("profile_id"),
            McpAuditStatus::Ok,
            elapsed_ms(started),
            &format!("Rendered prompt `{name}`"),
        );
        JsonRpcResponse::ok(id, result)
    }

    async fn handle_tools_call(
        &self,
        id: Value,
        params: Option<Value>,
        started: Instant,
    ) -> JsonRpcResponse {
        let Some(tool_name) = params
            .as_ref()
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return JsonRpcResponse::err(
                id,
                JSONRPC_INVALID_PARAMS,
                "Missing required parameter `name` in tools/call",
            );
        };

        let args = params
            .as_ref()
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));

        let profile_hint = args
            .get("profile_id")
            .or_else(|| args.get("source_profile_id"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let outcome: Result<(Value, String), ToolCallFailure> = match tool_name {
            "list_profiles" => self.tool_list_profiles().await,
            "introspect_schema" => self.tool_introspect_schema(&args).await,
            "list_db_objects" => self.tool_list_db_objects(&args).await,
            "run_read_only_query" => self.tool_run_read_only_query(&args).await,
            "explain_query" => self.tool_explain_query(&args).await,
            "diff_schemas" => self.tool_diff_schemas(&args).await,
            "search_schema_objects" => self.tool_search_schema_objects(&args).await,
            unknown => {
                let msg = format!("Unknown MCP tool: {unknown}");
                self.audit.record(
                    "tools/call",
                    Some(unknown.to_string()),
                    profile_hint,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &msg,
                );
                return JsonRpcResponse::err(id, JSONRPC_METHOD_NOT_FOUND, msg);
            }
        };

        match outcome {
            Ok((payload, summary)) => {
                let text = serialize_bounded_json(&payload, DEFAULT_MAX_OUTPUT_BYTES);
                self.audit.record(
                    "tools/call",
                    Some(tool_name.to_string()),
                    profile_hint,
                    McpAuditStatus::Ok,
                    elapsed_ms(started),
                    &summary,
                );
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": false
                    }),
                )
            }
            Err(ToolCallFailure::Denied(msg)) => {
                let redacted = Redactor::redact(&msg);
                self.audit.record(
                    "tools/call",
                    Some(tool_name.to_string()),
                    profile_hint,
                    McpAuditStatus::Denied,
                    elapsed_ms(started),
                    &redacted,
                );
                let text = serde_json::to_string(&json!({
                    "error": redacted,
                    "code": "ACCESS_DENIED"
                }))
                .unwrap_or_else(|_| {
                    "{\"error\":\"Access denied\",\"code\":\"ACCESS_DENIED\"}".to_string()
                });
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": true
                    }),
                )
            }
            Err(ToolCallFailure::InvalidParams(msg)) => {
                let redacted = Redactor::redact(&msg);
                self.audit.record(
                    "tools/call",
                    Some(tool_name.to_string()),
                    profile_hint,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &redacted,
                );
                let text = serde_json::to_string(&json!({
                    "error": redacted,
                    "code": "INVALID_PARAMS"
                }))
                .unwrap_or_else(|_| {
                    "{\"error\":\"Invalid parameters\",\"code\":\"INVALID_PARAMS\"}".to_string()
                });
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": true
                    }),
                )
            }
            Err(ToolCallFailure::Error(msg)) => {
                let redacted = Redactor::redact(&msg);
                self.audit.record(
                    "tools/call",
                    Some(tool_name.to_string()),
                    profile_hint,
                    McpAuditStatus::Error,
                    elapsed_ms(started),
                    &redacted,
                );
                let text = serde_json::to_string(&json!({
                    "error": redacted,
                    "code": "TOOL_ERROR"
                }))
                .unwrap_or_else(|_| {
                    "{\"error\":\"Tool execution failed\",\"code\":\"TOOL_ERROR\"}".to_string()
                });
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": true
                    }),
                )
            }
        }
    }

    async fn tool_list_profiles(&self) -> Result<(Value, String), ToolCallFailure> {
        let profiles = self
            .list_allowed_profiles()
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let summaries: Vec<McpProfileSummary> = profiles
            .iter()
            .map(McpProfileSummary::from_config)
            .collect();
        let count = summaries.len();
        Ok((
            json!({
                "readOnlyEnforced": true,
                "profiles": summaries
            }),
            format!("Returned {count} MCP-allowed profile(s)"),
        ))
    }

    async fn tool_introspect_schema(
        &self,
        args: &Value,
    ) -> Result<(Value, String), ToolCallFailure> {
        let profile_id = require_string_arg(args, "profile_id")?;
        let profile = self.resolve_allowed_profile(&profile_id).await?;
        let schema = self
            .introspect_profile_schema(&profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let table_count: usize = schema.namespaces.iter().map(|n| n.tables.len()).sum();
        Ok((
            json!({
                "profileId": profile.profile_id.to_string(),
                "profileName": Redactor::redact(&profile.name),
                "engine": profile.engine,
                "environment": profile.environment,
                "readOnly": true,
                "schema": schema
            }),
            format!(
                "Introspected {} namespace(s), {} table(s) (0 rows read)",
                schema.namespaces.len(),
                table_count
            ),
        ))
    }

    async fn tool_list_db_objects(&self, args: &Value) -> Result<(Value, String), ToolCallFailure> {
        let profile_id = require_string_arg(args, "profile_id")?;
        let schema_filter = optional_string_arg(args, "schema")?;
        let profile = self.resolve_allowed_profile(&profile_id).await?;

        let driver = self
            .open_read_only_driver(&profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let res = inspect_db_objects_with_driver(
            driver.as_ref(),
            &profile,
            schema_filter.as_deref(),
            self.config().effective_timeout_ms(),
        )
        .await;
        let _ = driver.disconnect().await;

        let objects = res.map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let total = objects.views.len()
            + objects.routines.len()
            + objects.triggers.len()
            + objects.sequences.len();
        Ok((
            json!({
                "profileId": profile.profile_id.to_string(),
                "engine": profile.engine,
                "views": objects.views,
                "routines": objects.routines,
                "triggers": objects.triggers,
                "sequences": objects.sequences,
                "warnings": objects.warnings
            }),
            format!("Listed {total} database object(s)"),
        ))
    }

    async fn tool_run_read_only_query(
        &self,
        args: &Value,
    ) -> Result<(Value, String), ToolCallFailure> {
        let profile_id = require_string_arg(args, "profile_id")?;
        let sql = require_string_arg(args, "sql")?;
        if sql.len() > MAX_SQL_INPUT_BYTES {
            return Err(ToolCallFailure::InvalidParams(format!(
                "SQL input exceeds maximum size of {} KiB",
                MAX_SQL_INPUT_BYTES / 1024
            )));
        }

        let requested_max_rows = args
            .get("max_rows")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        let profile = self.resolve_allowed_profile(&profile_id).await?;
        let dialect = profile.engine.default_dialect().ok_or_else(|| {
            ToolCallFailure::InvalidParams(format!(
                "Profile `{}` uses non-SQL engine `{:?}`",
                profile.profile_id, profile.engine
            ))
        })?;

        // Layer 1 & 2: Strict SQL Lexer + PreExecutionPolicy validation BEFORE touching DB.
        let validated_sql = self
            .validate_strict_read_only_sql(&profile, dialect, &sql, false)
            .await?;

        let cfg = self.config();
        let max_rows = cfg.effective_max_rows(requested_max_rows) as usize;
        let timeout_ms = cfg.effective_timeout_ms();

        // Layer 3: Open database session strictly in Read-Only mode (`read_only = true`).
        let driver = self
            .open_read_only_driver(&profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;

        let cancel = CancellationToken::new();
        let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true)
            .with_confirmed_dangerous(false)
            .with_cancellation_token(cancel.clone());

        let exec_result = async {
            let rel = driver.relational().ok_or_else(|| {
                CairnError::unsupported("profile driver does not support relational SQL")
            })?;

            let fut = rel.execute_query(&ctx, &validated_sql);
            let outcome = match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
                Ok(res) => res?,
                Err(_) => {
                    cancel.cancel();
                    let _ = rel.cancel_query(ctx.request_id).await;
                    return Err(CairnError::timeout(format!(
                        "read-only MCP query exceeded timeout of {timeout_ms} ms"
                    )));
                }
            };

            match outcome {
                RelationalExecutionOutcome::ResultSet {
                    handle,
                    columns,
                    elapsed_ms,
                } => {
                    let fetch_limit = max_rows.saturating_add(1);
                    let raw_rows = handle.read_rows_as_text(fetch_limit, &cancel)?;
                    let total_rows = handle.total_rows;
                    drop(handle);

                    let mut truncated = raw_rows.len() > max_rows || total_rows > max_rows as u64;
                    let mut truncation_reason: Option<&'static str> =
                        if truncated { Some("max_rows") } else { None };

                    let col_names: Vec<String> = columns
                        .iter()
                        .map(|c| Redactor::redact(&c.name))
                        .collect();
                    let col_meta: Vec<Value> = columns
                        .iter()
                        .map(|c| {
                            json!({
                                "name": Redactor::redact(&c.name),
                                "dataType": Redactor::redact(&c.data_type),
                                "nullable": c.nullable
                            })
                        })
                        .collect();

                    let mut rows_json: Vec<Value> = Vec::with_capacity(max_rows.min(raw_rows.len()));
                    let mut approx_bytes = 2048usize;
                    let byte_budget = DEFAULT_MAX_OUTPUT_BYTES.saturating_sub(2048);

                    for raw_row in raw_rows.into_iter().take(max_rows) {
                        let mut obj = serde_json::Map::with_capacity(col_names.len());
                        let mut row_bytes = 16usize;
                        for (idx, col_name) in col_names.iter().enumerate() {
                            let val = match raw_row.get(idx).and_then(|c| c.as_deref()) {
                                Some(cell) => {
                                    let redacted = Redactor::redact(cell);
                                    let clipped = truncate_chars(&redacted, MAX_CELL_PREVIEW_CHARS);
                                    row_bytes = row_bytes
                                        .saturating_add(col_name.len())
                                        .saturating_add(clipped.len())
                                        .saturating_add(8);
                                    Value::String(clipped)
                                }
                                None => {
                                    row_bytes =
                                        row_bytes.saturating_add(col_name.len()).saturating_add(8);
                                    Value::Null
                                }
                            };
                            obj.insert(col_name.clone(), val);
                        }

                        if !rows_json.is_empty()
                            && approx_bytes.saturating_add(row_bytes) > byte_budget
                        {
                            truncated = true;
                            truncation_reason = Some("output_byte_limit");
                            break;
                        }
                        approx_bytes = approx_bytes.saturating_add(row_bytes);
                        rows_json.push(Value::Object(obj));
                    }

                    // Final exact serialized-size guard to strictly uphold <= 128 KiB.
                    let mut payload = build_query_payload(
                        &profile,
                        &col_meta,
                        &rows_json,
                        total_rows,
                        truncated,
                        truncation_reason,
                        elapsed_ms,
                    );
                    while serde_json::to_vec(&payload)
                        .map(|v| v.len() > DEFAULT_MAX_OUTPUT_BYTES)
                        .unwrap_or(false)
                        && !rows_json.is_empty()
                    {
                        rows_json.pop();
                        truncated = true;
                        truncation_reason = Some("output_byte_limit");
                        payload = build_query_payload(
                            &profile,
                            &col_meta,
                            &rows_json,
                            total_rows,
                            truncated,
                            truncation_reason,
                            elapsed_ms,
                        );
                    }

                    let summary = format!(
                        "Executed read-only query: returned {} row(s) (truncated={truncated}) in {elapsed_ms}ms",
                        rows_json.len()
                    );
                    Ok((payload, summary))
                }
                RelationalExecutionOutcome::Affected { .. } => Err(CairnError::read_only_violation(
                    "Read-only MCP mode rejected a non-result-set mutating statement",
                )),
            }
        }
        .await;

        let _ = driver.disconnect().await;

        match exec_result {
            Ok(ok) => Ok(ok),
            Err(CairnError::ReadOnlyViolation(msg)) | Err(CairnError::PolicyDenied(msg)) => {
                Err(ToolCallFailure::Denied(msg))
            }
            Err(other) => Err(ToolCallFailure::Error(other.to_string())),
        }
    }

    async fn tool_explain_query(&self, args: &Value) -> Result<(Value, String), ToolCallFailure> {
        let profile_id = require_string_arg(args, "profile_id")?;
        let sql = require_string_arg(args, "sql")?;
        if sql.len() > MAX_SQL_INPUT_BYTES {
            return Err(ToolCallFailure::InvalidParams(format!(
                "SQL input exceeds maximum size of {} KiB",
                MAX_SQL_INPUT_BYTES / 1024
            )));
        }

        let profile = self.resolve_allowed_profile(&profile_id).await?;
        let dialect = profile.engine.default_dialect().ok_or_else(|| {
            ToolCallFailure::InvalidParams(format!(
                "Profile `{}` uses non-SQL engine `{:?}`",
                profile.profile_id, profile.engine
            ))
        })?;

        if contains_explain_analyze_directive(&sql, dialect) {
            return Err(ToolCallFailure::Denied(
                "EXPLAIN ANALYZE is blocked in MCP read-only mode; use standard non-executing EXPLAIN only".to_string(),
            ));
        }

        let inner_sql = strip_leading_explain_prefix(&sql).trim().to_string();
        let validated_inner = self
            .validate_strict_read_only_sql(&profile, dialect, &inner_sql, true)
            .await?;

        let timeout_ms = self.config().effective_timeout_ms();
        let driver = self
            .open_read_only_driver(&profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;

        let cancel = CancellationToken::new();
        let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true)
            .with_confirmed_dangerous(false)
            .with_cancellation_token(cancel.clone());

        let plan_res: CairnResult<ExplainPlanResult> = async {
            let rel = driver.relational().ok_or_else(|| {
                CairnError::unsupported("profile driver does not support relational SQL")
            })?;
            // ALWAYS pass `analyze = false` so EXPLAIN never executes mutating or expensive plans.
            match tokio::time::timeout(
                Duration::from_millis(timeout_ms),
                rel.explain_structured(&ctx, &validated_inner, false),
            )
            .await
            {
                Ok(res) => res,
                Err(_) => {
                    cancel.cancel();
                    let _ = rel.cancel_query(ctx.request_id).await;
                    Err(CairnError::timeout(format!(
                        "EXPLAIN exceeded timeout of {timeout_ms} ms"
                    )))
                }
            }
        }
        .await;

        let _ = driver.disconnect().await;

        let mut plan = plan_res.map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        plan.raw_plan = Redactor::redact(&plan.raw_plan);
        for warning in &mut plan.warnings {
            warning.message = Redactor::redact(&warning.message);
        }

        let warn_count = plan.warnings.len();
        let node_count = plan.root_nodes.len();
        Ok((
            json!({
                "profileId": profile.profile_id.to_string(),
                "analyzed": false,
                "plan": plan
            }),
            format!("Generated EXPLAIN plan ({node_count} root node(s), {warn_count} warning(s))"),
        ))
    }

    async fn tool_diff_schemas(&self, args: &Value) -> Result<(Value, String), ToolCallFailure> {
        let source_id = require_string_arg(args, "source_profile_id")?;
        let target_id = require_string_arg(args, "target_profile_id")?;
        let dialect_override = optional_string_arg(args, "dialect")?;

        let source_profile = self.resolve_allowed_profile(&source_id).await?;
        let target_profile = self.resolve_allowed_profile(&target_id).await?;

        let dialect = match dialect_override.as_deref() {
            Some(raw) => parse_sql_dialect(raw).ok_or_else(|| {
                ToolCallFailure::InvalidParams(format!("Unsupported SQL dialect `{raw}`"))
            })?,
            None => target_profile
                .engine
                .default_dialect()
                .or_else(|| source_profile.engine.default_dialect())
                .unwrap_or(SqlDialect::Ansi),
        };

        let source_schema = self
            .introspect_profile_schema(&source_profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let target_schema = self
            .introspect_profile_schema(&target_profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;

        // Destructive DROP statements are ALWAYS omitted from `combined_sql` by default; NEVER executes DDL.
        let report = diff_schemas(
            &source_schema,
            &target_schema,
            dialect,
            &SchemaDiffOptions {
                include_destructive: false,
            },
        );

        let item_count = report.items.len();
        let destructive_count = report.summary.destructive_count;
        Ok((
            json!({
                "sourceProfileId": source_profile.profile_id.to_string(),
                "targetProfileId": target_profile.profile_id.to_string(),
                "includeDestructive": false,
                "report": report
            }),
            format!(
                "Diffed schemas: {item_count} change(s) ({destructive_count} destructive omitted from combinedSql)"
            ),
        ))
    }

    async fn tool_search_schema_objects(
        &self,
        args: &Value,
    ) -> Result<(Value, String), ToolCallFailure> {
        let profile_id = require_string_arg(args, "profile_id")?;
        let query = require_string_arg(args, "query")?;
        if query.len() > 256 {
            return Err(ToolCallFailure::InvalidParams(
                "Search query exceeds maximum length of 256 bytes".to_string(),
            ));
        }

        let profile = self.resolve_allowed_profile(&profile_id).await?;
        let needle = query.to_ascii_lowercase();

        let driver = self
            .open_read_only_driver(&profile)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let timeout_ms = self.config().effective_timeout_ms();

        let search_res: CairnResult<Vec<McpSchemaSearchMatch>> = async {
            let rel = driver.relational().ok_or_else(|| {
                CairnError::unsupported("profile driver does not support relational SQL")
            })?;
            let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true);
            let schema = tokio::time::timeout(
                Duration::from_millis(timeout_ms),
                rel.introspect_schema(&ctx),
            )
            .await
            .map_err(|_| CairnError::timeout("schema introspection timed out"))??;

            let mut matches = Vec::new();
            'outer: for ns in &schema.namespaces {
                for table in &ns.tables {
                    if table.name.to_ascii_lowercase().contains(&needle) {
                        let kind = if table.kind.to_ascii_uppercase().contains("VIEW") {
                            "view"
                        } else {
                            "table"
                        };
                        matches.push(McpSchemaSearchMatch {
                            kind: kind.to_string(),
                            namespace: ns.name.clone(),
                            name: table.name.clone(),
                            parent: None,
                            detail: Some(format!("{} column(s)", table.columns.len())),
                        });
                        if matches.len() >= MAX_SEARCH_MATCHES {
                            break 'outer;
                        }
                    }

                    for col in &table.columns {
                        if col.name.to_ascii_lowercase().contains(&needle)
                            || col.data_type.to_ascii_lowercase().contains(&needle)
                        {
                            matches.push(McpSchemaSearchMatch {
                                kind: "column".to_string(),
                                namespace: ns.name.clone(),
                                name: col.name.clone(),
                                parent: Some(table.name.clone()),
                                detail: Some(format!(
                                    "{}{}{}",
                                    col.data_type,
                                    if col.is_primary_key { " PK" } else { "" },
                                    if col.nullable { "" } else { " NOT NULL" }
                                )),
                            });
                            if matches.len() >= MAX_SEARCH_MATCHES {
                                break 'outer;
                            }
                        }
                    }

                    for idx in &table.indexes {
                        if idx.name.to_ascii_lowercase().contains(&needle)
                            || idx
                                .columns
                                .iter()
                                .any(|c| c.to_ascii_lowercase().contains(&needle))
                        {
                            matches.push(McpSchemaSearchMatch {
                                kind: "index".to_string(),
                                namespace: ns.name.clone(),
                                name: idx.name.clone(),
                                parent: Some(table.name.clone()),
                                detail: Some(format!(
                                    "{}({})",
                                    if idx.unique { "UNIQUE " } else { "" },
                                    idx.columns.join(", ")
                                )),
                            });
                            if matches.len() >= MAX_SEARCH_MATCHES {
                                break 'outer;
                            }
                        }
                    }

                    for fk in &table.foreign_keys {
                        if fk.name.to_ascii_lowercase().contains(&needle)
                            || fk.referenced_table.to_ascii_lowercase().contains(&needle)
                            || fk
                                .columns
                                .iter()
                                .any(|c| c.to_ascii_lowercase().contains(&needle))
                        {
                            matches.push(McpSchemaSearchMatch {
                                kind: "foreign_key".to_string(),
                                namespace: ns.name.clone(),
                                name: fk.name.clone(),
                                parent: Some(table.name.clone()),
                                detail: Some(format!(
                                    "({}) -> {}({})",
                                    fk.columns.join(", "),
                                    fk.referenced_table,
                                    fk.referenced_columns.join(", ")
                                )),
                            });
                            if matches.len() >= MAX_SEARCH_MATCHES {
                                break 'outer;
                            }
                        }
                    }
                }
            }

            // Also include views/routines/triggers/sequences if budget remains.
            if matches.len() < MAX_SEARCH_MATCHES {
                if let Ok(objs) =
                    inspect_db_objects_with_driver(driver.as_ref(), &profile, None, timeout_ms)
                        .await
                {
                    let existing_views: HashSet<String> = matches
                        .iter()
                        .filter(|m| m.kind == "view")
                        .map(|m| m.name.to_ascii_lowercase())
                        .collect();

                    for item in objs
                        .views
                        .into_iter()
                        .chain(objs.routines)
                        .chain(objs.triggers)
                        .chain(objs.sequences)
                    {
                        if matches.len() >= MAX_SEARCH_MATCHES {
                            break;
                        }
                        if item.kind == McpDbObjectKind::View
                            && existing_views.contains(&item.name.to_ascii_lowercase())
                        {
                            continue;
                        }
                        if item.name.to_ascii_lowercase().contains(&needle)
                            || item
                                .table_name
                                .as_deref()
                                .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                        {
                            let kind_str = match item.kind {
                                McpDbObjectKind::View => "view",
                                McpDbObjectKind::Function => "function",
                                McpDbObjectKind::Procedure => "procedure",
                                McpDbObjectKind::Trigger => "trigger",
                                McpDbObjectKind::Sequence => "sequence",
                            };
                            matches.push(McpSchemaSearchMatch {
                                kind: kind_str.to_string(),
                                namespace: item.schema,
                                name: item.name,
                                parent: item.table_name,
                                detail: item.return_type.or(item.language),
                            });
                        }
                    }
                }
            }

            Ok(matches)
        }
        .await;

        let _ = driver.disconnect().await;

        let matches = search_res.map_err(|e| ToolCallFailure::Error(e.to_string()))?;
        let count = matches.len();
        Ok((
            json!({
                "profileId": profile.profile_id.to_string(),
                "query": Redactor::redact(&query),
                "totalMatches": count,
                "truncated": count >= MAX_SEARCH_MATCHES,
                "matches": matches
            }),
            format!("Found {count} schema match(es)"),
        ))
    }

    async fn validate_strict_read_only_sql(
        &self,
        profile: &ConnectionConfig,
        dialect: SqlDialect,
        sql: &str,
        allow_plain_select_only: bool,
    ) -> Result<String, ToolCallFailure> {
        let trimmed = sql.trim();
        if trimmed.is_empty() {
            return Err(ToolCallFailure::InvalidParams(
                "SQL query must not be empty".to_string(),
            ));
        }
        if !allow_plain_select_only && contains_explain_analyze_directive(trimmed, dialect) {
            return Err(ToolCallFailure::Denied(
                "EXPLAIN ANALYZE is blocked in MCP read-only mode".to_string(),
            ));
        }

        let statements = split_statements(trimmed, dialect);
        if statements.is_empty() {
            return Err(ToolCallFailure::InvalidParams(
                "SQL input contains no executable statement".to_string(),
            ));
        }
        if statements.len() > 1 {
            return Err(ToolCallFailure::Denied(
                "Multi-statement SQL batches are blocked in MCP read-only mode; submit a single read-only query".to_string(),
            ));
        }

        let stmt = &statements[0];
        if stmt.kind != StatementKind::Read {
            let kw = stmt.first_keyword.as_deref().unwrap_or("UNKNOWN");
            return Err(ToolCallFailure::Denied(format!(
                "MCP Read-Only enforcement blocked {:?} statement (`{kw}`)",
                stmt.kind
            )));
        }

        let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true)
            .with_confirmed_dangerous(false);
        let intent = ExecutionIntent::RelationalSql {
            context: ctx,
            engine: profile.engine,
            sql: stmt.raw_slice.clone(),
            statements: statements.clone(),
        };
        let decision = self
            .policy
            .evaluate(&intent)
            .await
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;

        match decision {
            PolicyDecision::Allow => Ok(stmt.raw_slice.clone()),
            PolicyDecision::Deny { reason } | PolicyDecision::RequireConfirmation { reason } => {
                Err(ToolCallFailure::Denied(reason))
            }
        }
    }

    async fn list_allowed_profiles(&self) -> CairnResult<Vec<ConnectionConfig>> {
        let store = self.store.clone();
        let all = tokio::task::spawn_blocking(move || store.profiles().list())
            .await
            .map_err(|e| CairnError::internal(format!("profile list worker failed: {e}")))??;
        let cfg = self.config();
        Ok(all
            .into_iter()
            .filter(|p| cfg.is_profile_allowed(p))
            .collect())
    }

    async fn resolve_allowed_profile(
        &self,
        raw_profile_id: &str,
    ) -> Result<ConnectionConfig, ToolCallFailure> {
        let parsed_id = Uuid::parse_str(raw_profile_id.trim()).map_err(|_| {
            ToolCallFailure::InvalidParams(format!(
                "Invalid profile_id UUID `{}`",
                Redactor::redact(raw_profile_id)
            ))
        })?;

        let store = self.store.clone();
        let profile_opt = tokio::task::spawn_blocking(move || store.profiles().get(parsed_id))
            .await
            .map_err(|e| ToolCallFailure::Error(format!("profile lookup worker failed: {e}")))?
            .map_err(|e| ToolCallFailure::Error(e.to_string()))?;

        let Some(profile) = profile_opt else {
            return Err(ToolCallFailure::Denied(format!(
                "Profile `{parsed_id}` is not available or not allowlisted for MCP access"
            )));
        };

        let cfg = self.config();
        if !cfg.is_profile_allowed(&profile) {
            if profile.environment.is_production() && !cfg.include_production_profiles {
                return Err(ToolCallFailure::Denied(format!(
                    "Production profile `{}` is blocked by MCP security policy; explicitly opt in to Production profiles and allowlist it first",
                    profile.profile_id
                )));
            }
            return Err(ToolCallFailure::Denied(format!(
                "Profile `{}` is not in the MCP allowed_profile_ids allowlist",
                profile.profile_id
            )));
        }

        Ok(profile)
    }

    async fn open_read_only_driver(
        &self,
        profile: &ConnectionConfig,
    ) -> CairnResult<Arc<dyn DataSourceDriver>> {
        let mut ro_profile = profile.clone();
        ro_profile.read_only = true;
        self.driver_resolver.open_read_only(&ro_profile).await
    }

    async fn introspect_profile_schema(
        &self,
        profile: &ConnectionConfig,
    ) -> CairnResult<RelationalSchema> {
        let timeout_ms = self.config().effective_timeout_ms();
        let driver = self.open_read_only_driver(profile).await?;
        let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true);
        let res = async {
            let rel = driver.relational().ok_or_else(|| {
                CairnError::unsupported("schema introspection requires a relational SQL profile")
            })?;
            tokio::time::timeout(
                Duration::from_millis(timeout_ms),
                rel.introspect_schema(&ctx),
            )
            .await
            .map_err(|_| CairnError::timeout("schema introspection timed out"))?
        }
        .await;
        let _ = driver.disconnect().await;
        res
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn require_string_arg(args: &Value, key: &str) -> Result<String, ToolCallFailure> {
    let Some(raw) = args.get(key).and_then(Value::as_str) else {
        return Err(ToolCallFailure::InvalidParams(format!(
            "Missing required string parameter `{key}`"
        )));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ToolCallFailure::InvalidParams(format!(
            "Parameter `{key}` must not be empty"
        )));
    }
    Ok(trimmed.to_string())
}

fn optional_string_arg(args: &Value, key: &str) -> Result<Option<String>, ToolCallFailure> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(ToolCallFailure::InvalidParams(format!(
            "Parameter `{key}` must be a string"
        )));
    };
    if raw.chars().any(char::is_control) {
        return Err(ToolCallFailure::InvalidParams(format!(
            "Parameter `{key}` must not contain control characters"
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

fn build_query_payload(
    profile: &ConnectionConfig,
    columns: &[Value],
    rows: &[Value],
    total_rows: u64,
    truncated: bool,
    truncation_reason: Option<&str>,
    elapsed_ms: u64,
) -> Value {
    json!({
        "profileId": profile.profile_id.to_string(),
        "readOnly": true,
        "columns": columns,
        "rows": rows,
        "rowCount": rows.len(),
        "totalRows": total_rows,
        "truncated": truncated,
        "truncationReason": truncation_reason,
        "elapsedMs": elapsed_ms
    })
}

fn contains_explain_analyze_directive(sql: &str, dialect: SqlDialect) -> bool {
    let tokens = lex_sql(sql, dialect);
    let mut words = Vec::new();
    for tok in tokens {
        match tok.kind {
            SqlTokenKind::Whitespace | SqlTokenKind::LineComment | SqlTokenKind::BlockComment => {
                continue
            }
            SqlTokenKind::Word => {
                if let Some(slice) = sql.get(tok.start..tok.end) {
                    words.push(slice.to_ascii_uppercase());
                }
                if words.len() >= 8 {
                    break;
                }
            }
            SqlTokenKind::LParen | SqlTokenKind::RParen | SqlTokenKind::Other => continue,
            _ => break,
        }
    }
    let Some(first) = words.first().map(String::as_str) else {
        return false;
    };
    if matches!(first, "ANALYZE" | "ANALYSE") {
        return true;
    }
    if first == "EXPLAIN" {
        return words
            .iter()
            .skip(1)
            .any(|w| matches!(w.as_str(), "ANALYZE" | "ANALYSE"));
    }
    false
}

fn parse_sql_dialect(raw: &str) -> Option<SqlDialect> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ansi" => Some(SqlDialect::Ansi),
        "postgres" | "postgresql" | "cockroachdb" | "redshift" => Some(SqlDialect::Postgres),
        "mysql" | "mariadb" | "tidb" => Some(SqlDialect::Mysql),
        "sqlite" | "libsql" => Some(SqlDialect::Sqlite),
        "spanner" | "spanner_google_sql" | "googlesql" => Some(SqlDialect::SpannerGoogleSql),
        "clickhouse" => Some(SqlDialect::ClickHouse),
        "bigquery" => Some(SqlDialect::BigQuery),
        "cql" | "cassandra" => Some(SqlDialect::Cql),
        "tsql" | "t_sql" | "sqlserver" | "mssql" => Some(SqlDialect::TSql),
        "duckdb" => Some(SqlDialect::DuckDb),
        "snowflake" => Some(SqlDialect::Snowflake),
        "athena" => Some(SqlDialect::Athena),
        "oracle" => Some(SqlDialect::Oracle),
        _ => None,
    }
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        raw.to_string()
    } else {
        let mut out: String = raw.chars().take(max_chars).collect();
        out.push_str("...[truncated]");
        out
    }
}

fn serialize_bounded_json(value: &Value, max_bytes: usize) -> String {
    let serialized = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    let redacted = Redactor::redact(&serialized);
    if redacted.len() <= max_bytes {
        return redacted;
    }
    // Enforce hard byte cap even for very large schema snapshots.
    let preview_budget = max_bytes.saturating_sub(256);
    let mut preview = String::new();
    for ch in redacted.chars() {
        if preview.len().saturating_add(ch.len_utf8()) > preview_budget {
            break;
        }
        preview.push(ch);
    }
    serde_json::to_string(&json!({
        "truncated": true,
        "truncationReason": "output_byte_limit",
        "maxBytes": max_bytes,
        "preview": preview
    }))
    .unwrap_or_else(|_| {
        "{\"truncated\":true,\"truncationReason\":\"output_byte_limit\"}".to_string()
    })
}

async fn run_internal_readonly_rows(
    rel: &dyn RelationalDriver,
    ctx: &ExecutionContext,
    sql: &str,
    limit: usize,
    timeout_ms: u64,
) -> CairnResult<Vec<Vec<Option<String>>>> {
    let outcome = tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        rel.execute_query(ctx, sql),
    )
    .await
    .map_err(|_| CairnError::timeout("database object inspection query timed out"))??;

    match outcome {
        RelationalExecutionOutcome::ResultSet { handle, .. } => {
            let rows = handle.read_rows_as_text(limit, &ctx.cancel)?;
            drop(handle);
            Ok(rows)
        }
        RelationalExecutionOutcome::Affected { .. } => Ok(Vec::new()),
    }
}

fn clean_opt_cell(row: &[Option<String>], idx: usize) -> Option<String> {
    row.get(idx)
        .and_then(|c| c.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Redactor::redact)
}

fn clean_definition_cell(row: &[Option<String>], idx: usize) -> Option<String> {
    clean_opt_cell(row, idx).map(|s| truncate_chars(&s, MAX_DB_OBJECT_DEFINITION_CHARS))
}

fn build_schema_predicate(
    column: &str,
    schema_filter: Option<&str>,
    dialect: SqlDialect,
    system_schemas: &[&str],
) -> String {
    if let Some(schema) = schema_filter {
        let lit = format_sql_literal(Some(schema), dialect);
        return format!("{column} = {lit}");
    }
    let excluded = system_schemas
        .iter()
        .map(|s| format_sql_literal(Some(s), dialect))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{column} NOT IN ({excluded})")
}

fn parse_routine_kind(raw: Option<&str>) -> McpDbObjectKind {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("procedure") => McpDbObjectKind::Procedure,
        _ => McpDbObjectKind::Function,
    }
}

async fn inspect_db_objects_with_driver(
    driver: &dyn DataSourceDriver,
    profile: &ConnectionConfig,
    schema_ref: Option<&str>,
    timeout_ms: u64,
) -> CairnResult<McpDbObjectsResult> {
    let rel = driver.relational().ok_or_else(|| {
        CairnError::unsupported("database object inspection requires a relational SQL connection")
    })?;
    let engine = driver.engine_id();
    let dialect = rel.dialect();
    let ctx = ExecutionContext::new(profile.profile_id, profile.environment, true);

    let mut resp = McpDbObjectsResult::default();
    let limit = MAX_DB_OBJECTS_PER_KIND;

    match engine {
        EngineId::Sqlite | EngineId::Libsql => {
            let (catalog, schema_name) = match schema_ref {
                None => ("sqlite_master", "main"),
                Some(s) if s.eq_ignore_ascii_case("main") => ("sqlite_master", "main"),
                Some(s) if s.eq_ignore_ascii_case("temp") => ("sqlite_temp_master", "temp"),
                Some(_) => return Ok(resp),
            };

            let views_sql = format!(
                "SELECT name, sql FROM {catalog} \
                 WHERE type = 'view' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &views_sql, limit, timeout_ms).await {
                Ok(rows) => {
                    for row in rows {
                        if let Some(name) = clean_opt_cell(&row, 0) {
                            resp.views.push(McpDbObjectSummary {
                                kind: McpDbObjectKind::View,
                                schema: schema_name.to_string(),
                                name,
                                definition: clean_definition_cell(&row, 1),
                                return_type: None,
                                language: None,
                                table_name: None,
                            });
                        }
                    }
                }
                Err(err) => resp.warnings.push(format!(
                    "Failed to list views: {}",
                    Redactor::redact(&err.to_string())
                )),
            }

            let triggers_sql = format!(
                "SELECT name, tbl_name, sql FROM {catalog} \
                 WHERE type = 'trigger' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name LIMIT {limit}"
            );
            match run_internal_readonly_rows(rel, &ctx, &triggers_sql, limit, timeout_ms).await {
                Ok(rows) => {
                    for row in rows {
                        if let Some(name) = clean_opt_cell(&row, 0) {
                            resp.triggers.push(McpDbObjectSummary {
                                kind: McpDbObjectKind::Trigger,
                                schema: schema_name.to_string(),
                                name,
                                definition: clean_definition_cell(&row, 2),
                                return_type: None,
                                language: None,
                                table_name: clean_opt_cell(&row, 1),
                            });
                        }
                    }
                }
                Err(err) => resp.warnings.push(format!(
                    "Failed to list triggers: {}",
                    Redactor::redact(&err.to_string())
                )),
            }
        }
        EngineId::Postgres | EngineId::CockroachDb | EngineId::Redshift => {
            let pg_sys = ["pg_catalog", "information_schema", "pg_toast"];

            let view_pred = build_schema_predicate("schemaname", schema_ref, dialect, &pg_sys);
            let views_sql = format!(
                "SELECT schemaname, viewname, definition \
                 FROM pg_views \
                 WHERE {view_pred} AND schemaname NOT LIKE 'pg_temp_%' \
                 ORDER BY schemaname, viewname LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &views_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.views.push(McpDbObjectSummary {
                            kind: McpDbObjectKind::View,
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 2),
                            return_type: None,
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }

            let proc_pred = build_schema_predicate("n.nspname", schema_ref, dialect, &pg_sys);
            let pg_proc_sql = format!(
                "SELECT n.nspname, p.proname, \
                        CASE WHEN p.prokind = 'p' THEN 'procedure' ELSE 'function' END, \
                        pg_catalog.pg_get_function_result(p.oid), \
                        l.lanname, \
                        pg_catalog.pg_get_functiondef(p.oid) \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
                 WHERE p.prokind IN ('f', 'p') AND {proc_pred} AND n.nspname NOT LIKE 'pg_temp_%' \
                 ORDER BY n.nspname, p.proname LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &pg_proc_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.routines.push(McpDbObjectSummary {
                            kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 5),
                            return_type: clean_opt_cell(&row, 3),
                            language: clean_opt_cell(&row, 4),
                            table_name: None,
                        });
                    }
                }
            }

            let trig_pred = build_schema_predicate("trigger_schema", schema_ref, dialect, &pg_sys);
            let trig_sql = format!(
                "SELECT trigger_schema, trigger_name, event_object_table, action_statement \
                 FROM information_schema.triggers \
                 WHERE {trig_pred} \
                 ORDER BY trigger_schema, trigger_name LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &trig_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.triggers.push(McpDbObjectSummary {
                            kind: McpDbObjectKind::Trigger,
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 3),
                            return_type: None,
                            language: None,
                            table_name: clean_opt_cell(&row, 2),
                        });
                    }
                }
            }

            let seq_pred = build_schema_predicate("sequence_schema", schema_ref, dialect, &pg_sys);
            let seq_sql = format!(
                "SELECT sequence_schema, sequence_name, data_type \
                 FROM information_schema.sequences \
                 WHERE {seq_pred} \
                 ORDER BY sequence_schema, sequence_name LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &seq_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.sequences.push(McpDbObjectSummary {
                            kind: McpDbObjectKind::Sequence,
                            schema,
                            name,
                            definition: None,
                            return_type: clean_opt_cell(&row, 2),
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }
        }
        EngineId::Mysql | EngineId::MariaDb | EngineId::TiDb => {
            let mysql_sys = ["information_schema", "mysql", "performance_schema", "sys"];

            let view_pred = build_schema_predicate("table_schema", schema_ref, dialect, &mysql_sys);
            let views_sql = format!(
                "SELECT table_schema, table_name, view_definition \
                 FROM information_schema.views \
                 WHERE {view_pred} \
                 ORDER BY table_schema, table_name LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &views_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.views.push(McpDbObjectSummary {
                            kind: McpDbObjectKind::View,
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 2),
                            return_type: None,
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }

            let rout_pred =
                build_schema_predicate("routine_schema", schema_ref, dialect, &mysql_sys);
            let rout_sql = format!(
                "SELECT routine_schema, routine_name, routine_type, data_type, routine_definition \
                 FROM information_schema.routines \
                 WHERE {rout_pred} \
                 ORDER BY routine_schema, routine_name LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &rout_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.routines.push(McpDbObjectSummary {
                            kind: parse_routine_kind(clean_opt_cell(&row, 2).as_deref()),
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 4),
                            return_type: clean_opt_cell(&row, 3),
                            language: None,
                            table_name: None,
                        });
                    }
                }
            }

            let trig_pred =
                build_schema_predicate("trigger_schema", schema_ref, dialect, &mysql_sys);
            let trig_sql = format!(
                "SELECT trigger_schema, trigger_name, event_object_table, action_statement \
                 FROM information_schema.triggers \
                 WHERE {trig_pred} \
                 ORDER BY trigger_schema, trigger_name LIMIT {limit}"
            );
            if let Ok(rows) =
                run_internal_readonly_rows(rel, &ctx, &trig_sql, limit, timeout_ms).await
            {
                for row in rows {
                    if let (Some(schema), Some(name)) =
                        (clean_opt_cell(&row, 0), clean_opt_cell(&row, 1))
                    {
                        resp.triggers.push(McpDbObjectSummary {
                            kind: McpDbObjectKind::Trigger,
                            schema,
                            name,
                            definition: clean_definition_cell(&row, 3),
                            return_type: None,
                            language: None,
                            table_name: clean_opt_cell(&row, 2),
                        });
                    }
                }
            }
        }
        other => {
            resp.warnings.push(format!(
                "Extended database object catalog inspection is not available for engine `{other:?}`; use introspect_schema for tables and views."
            ));
        }
    }

    Ok(resp)
}
