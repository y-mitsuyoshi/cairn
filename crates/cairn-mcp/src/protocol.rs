//! Open-standard JSON-RPC 2.0 and Model Context Protocol (MCP) wire types.
//!
//! Supports MCP protocol versions `2025-03-26` and `2024-11-05`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Latest supported MCP protocol version (`2025-03-26`).
pub const MCP_PROTOCOL_VERSION_2025_03_26: &str = "2025-03-26";

/// Previous widely deployed MCP protocol version (`2024-11-05`).
pub const MCP_PROTOCOL_VERSION_2024_11_05: &str = "2024-11-05";

/// Canonical server name advertised in `initialize`.
pub const MCP_SERVER_NAME: &str = "cairn";

/// Canonical server version advertised in `initialize`.
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Standard JSON-RPC 2.0 error codes.
pub const JSONRPC_PARSE_ERROR: i64 = -32700;
pub const JSONRPC_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_INTERNAL_ERROR: i64 = -32603;
/// Application-defined JSON-RPC error code for policy/access denial.
pub const MCP_ACCESS_DENIED_ERROR: i64 = -32001;

/// Negotiate the MCP protocol version requested by the client.
///
/// Per the MCP specification, if the client requests a version supported by the server,
/// echo that exact version; otherwise respond with the server's latest supported version
/// (`2025-03-26`) so the client can decide compatibility.
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    match requested.map(str::trim) {
        Some(MCP_PROTOCOL_VERSION_2024_11_05) => MCP_PROTOCOL_VERSION_2024_11_05,
        Some(MCP_PROTOCOL_VERSION_2025_03_26) => MCP_PROTOCOL_VERSION_2025_03_26,
        _ => MCP_PROTOCOL_VERSION_2025_03_26,
    }
}

/// Incoming JSON-RPC 2.0 request or notification.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

/// MCP Tool descriptor returned by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
}

/// MCP Resource descriptor returned by `resources/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceDefinition {
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: String,
}

/// MCP Prompt argument descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptArgument {
    pub name: String,
    pub description: String,
    pub required: bool,
}

/// MCP Prompt descriptor returned by `prompts/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptDefinition {
    pub name: String,
    pub description: String,
    pub arguments: Vec<McpPromptArgument>,
}

/// Built-in 7 strictly read-only MCP tools exposed by `cairn`.
pub fn builtin_tools() -> Vec<McpToolDefinition> {
    let ro_annotations = Some(json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    }));

    vec![
        McpToolDefinition {
            name: "list_profiles".to_string(),
            description: "List MCP-allowed saved database connection profiles (non-secret metadata only; read-only enforced).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "introspect_schema".to_string(),
            description: "Introspect tables, views, columns, data types, primary keys, foreign keys, and indexes for an MCP-allowed profile (schema metadata only, zero row data).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "description": "UUID of an MCP-allowed connection profile."
                    }
                },
                "required": ["profile_id"],
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "list_db_objects".to_string(),
            description: "List non-table database objects (views, routines/functions, triggers, sequences) and their DDL definitions for an MCP-allowed relational profile.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "description": "UUID of an MCP-allowed connection profile."
                    },
                    "schema": {
                        "type": "string",
                        "description": "Optional schema or namespace name filter."
                    }
                },
                "required": ["profile_id"],
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "run_read_only_query".to_string(),
            description: "Execute a single strictly read-only SQL query (SELECT/WITH/SHOW/DESCRIBE) against an MCP-allowed profile. Write, DDL, admin, and multi-statement queries are hard-blocked before touching the database.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "description": "UUID of an MCP-allowed connection profile."
                    },
                    "sql": {
                        "type": "string",
                        "description": "Single read-only SQL query to execute."
                    },
                    "max_rows": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 500,
                        "description": "Maximum rows to return (clamped to 1..=500, default 100)."
                    }
                },
                "required": ["profile_id", "sql"],
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "explain_query".to_string(),
            description: "Return a structured EXPLAIN execution plan and performance warnings for a read-only SQL query without executing mutating statements (ANALYZE is disabled).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "description": "UUID of an MCP-allowed connection profile."
                    },
                    "sql": {
                        "type": "string",
                        "description": "Single read-only SQL query to inspect."
                    }
                },
                "required": ["profile_id", "sql"],
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "diff_schemas".to_string(),
            description: "Compare two MCP-allowed relational profiles and return a structured SchemaDiffReport and non-destructive migration DDL preview (DROP statements omitted from combinedSql; never executes DDL).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "source_profile_id": {
                        "type": "string",
                        "description": "UUID of the desired/reference source profile."
                    },
                    "target_profile_id": {
                        "type": "string",
                        "description": "UUID of the target profile to compare against."
                    },
                    "dialect": {
                        "type": "string",
                        "description": "Optional SQL dialect override (e.g. postgres, mysql, sqlite)."
                    }
                },
                "required": ["source_profile_id", "target_profile_id"],
                "additionalProperties": false
            }),
            annotations: ro_annotations.clone(),
        },
        McpToolDefinition {
            name: "search_schema_objects".to_string(),
            description: "Search tables, views, columns, indexes, foreign keys, routines, triggers, and sequences across an MCP-allowed profile by substring.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "description": "UUID of an MCP-allowed connection profile."
                    },
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive substring to match against schema object names and types."
                    }
                },
                "required": ["profile_id", "query"],
                "additionalProperties": false
            }),
            annotations: ro_annotations,
        },
    ]
}

/// Built-in MCP prompts exposed by `prompts/list`.
pub fn builtin_prompts() -> Vec<McpPromptDefinition> {
    vec![
        McpPromptDefinition {
            name: "explain_schema".to_string(),
            description: "Summarize tables, relationships, primary/foreign keys, and indexing structure for a database profile.".to_string(),
            arguments: vec![McpPromptArgument {
                name: "profile_id".to_string(),
                description: "Optional UUID of an MCP-allowed profile to inspect.".to_string(),
                required: false,
            }],
        },
        McpPromptDefinition {
            name: "optimize_query".to_string(),
            description: "Analyze a SQL query's execution plan and schema indexes to suggest safe performance optimizations.".to_string(),
            arguments: vec![
                McpPromptArgument {
                    name: "sql".to_string(),
                    description: "SQL query to analyze and optimize.".to_string(),
                    required: true,
                },
                McpPromptArgument {
                    name: "profile_id".to_string(),
                    description: "Optional UUID of an MCP-allowed profile for EXPLAIN and schema lookup.".to_string(),
                    required: false,
                },
            ],
        },
        McpPromptDefinition {
            name: "review_migration".to_string(),
            description: "Review proposed DDL or a cross-profile schema diff for locking, data-loss risks, and rollback safety.".to_string(),
            arguments: vec![
                McpPromptArgument {
                    name: "sql".to_string(),
                    description: "Optional migration DDL script to review.".to_string(),
                    required: false,
                },
                McpPromptArgument {
                    name: "source_profile_id".to_string(),
                    description: "Optional source profile UUID for schema diff review.".to_string(),
                    required: false,
                },
                McpPromptArgument {
                    name: "target_profile_id".to_string(),
                    description: "Optional target profile UUID for schema diff review.".to_string(),
                    required: false,
                },
            ],
        },
    ]
}
