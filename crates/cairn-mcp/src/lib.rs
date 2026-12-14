//! Open-standard Model Context Protocol (MCP) server for `cairn`.
//!
//! Security & architectural invariants:
//! - Strictly **Read-Only enforced** at the engine layer (`read_only_enforced = true`),
//!   combining `SqlLexer` + `PreExecutionPolicy` pre-flight rejection with true Read-Only
//!   database sessions (`read_only = true`).
//! - Production profiles are excluded by default and remain blocked unless BOTH
//!   `include_production_profiles == true` AND the profile ID is explicitly allowlisted.
//! - Streamable HTTP transport binds strictly to `127.0.0.1:<port>` (never `0.0.0.0`),
//!   verifies a cryptographically random 32-byte hex Bearer token in constant time, and
//!   rejects non-loopback `Origin` headers with `403 Forbidden`.
//! - Every returned string, error message, and audit log summary passes through `Redactor`.

pub mod driver_bridge;
pub mod http;
pub mod protocol;
pub mod server;
pub mod stdio;

use std::collections::VecDeque;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use cairn_core::{
    CairnError, CairnResult, ConnectionConfig, EngineId, EnvironmentTag, Redactor, SecretString,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub use driver_bridge::{
    build_profile_tls_config, profile_tls_strict_tds8, McpDriverResolver, StoreDriverResolver,
};
pub use http::{
    is_allowed_mcp_origin, start_http_server, McpHttpServerConfig, McpHttpServerHandle,
    DEFAULT_MCP_HTTP_PORT, MAX_MCP_HTTP_BODY_BYTES, MAX_MCP_HTTP_CONCURRENT_CONNECTIONS,
};
pub use protocol::{
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, McpPromptDefinition, McpResourceDefinition,
    McpToolDefinition, MCP_PROTOCOL_VERSION_2024_11_05, MCP_PROTOCOL_VERSION_2025_03_26,
    MCP_SERVER_NAME, MCP_SERVER_VERSION,
};
pub use server::{McpServer, DEFAULT_MAX_OUTPUT_BYTES, HARD_MAX_ROWS, HARD_MAX_TIMEOUT_MS};
pub use stdio::{run_stdio_io, run_stdio_server, MAX_STDIO_LINE_BYTES};

/// Default maximum row count returned by `run_read_only_query`.
pub const DEFAULT_MCP_MAX_ROWS: u32 = 100;

/// Default query timeout in milliseconds (`15s`).
pub const DEFAULT_MCP_QUERY_TIMEOUT_MS: u64 = 15_000;

/// Maximum number of entries retained in the redacted in-memory MCP audit ring buffer.
pub const MAX_MCP_AUDIT_ENTRIES: usize = 100;

const MAX_AUDIT_SUMMARY_CHARS: usize = 256;

/// Crate-specific structured error type for MCP transport and protocol failures.
#[derive(Debug, Error)]
pub enum McpError {
    #[error("access denied: {0}")]
    AccessDenied(String),

    #[error("invalid MCP request: {0}")]
    InvalidRequest(String),

    #[error("method not found: {0}")]
    MethodNotFound(String),

    #[error("read-only policy violation: {0}")]
    ReadOnlyViolation(String),

    #[error("transport I/O error: {0}")]
    Transport(String),

    #[error("backend error: {0}")]
    Backend(String),
}

impl McpError {
    pub fn from_cairn(err: CairnError) -> Self {
        match err {
            CairnError::PolicyDenied(msg) | CairnError::ConfirmationRequired(msg) => {
                Self::AccessDenied(Redactor::redact(&msg))
            }
            CairnError::ReadOnlyViolation(msg) => Self::ReadOnlyViolation(Redactor::redact(&msg)),
            CairnError::InvalidInput(msg) => Self::InvalidRequest(Redactor::redact(&msg)),
            other => Self::Backend(Redactor::redact(&other.to_string())),
        }
    }
}

/// Engine-level access control and resource limit policy for the MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAccessConfig {
    /// Always enforced as `true` at the engine layer regardless of serialized input.
    #[serde(default = "always_true")]
    pub read_only_enforced: bool,
    /// Explicit allowlist of saved profile UUIDs exposed to MCP clients.
    #[serde(default)]
    pub allowed_profile_ids: Vec<String>,
    /// When `allowed_profile_ids` is empty and this flag is explicitly `true`, non-Production
    /// profiles are accessible. Production profiles are NEVER exposed via this flag.
    #[serde(default)]
    pub allow_all_non_prod: bool,
    /// Production profiles are ALWAYS blocked unless BOTH `include_production_profiles == true`
    /// AND the profile ID is explicitly listed in `allowed_profile_ids`.
    #[serde(default)]
    pub include_production_profiles: bool,
    /// Maximum rows returned per `run_read_only_query` call (default `100`, hard max `500`).
    #[serde(default = "default_max_rows")]
    pub max_rows: u32,
    /// Per-query execution timeout in milliseconds (default `15_000`, hard max `60_000`).
    #[serde(default = "default_timeout_ms")]
    pub query_timeout_ms: u64,
}

fn always_true() -> bool {
    true
}

fn default_max_rows() -> u32 {
    DEFAULT_MCP_MAX_ROWS
}

fn default_timeout_ms() -> u64 {
    DEFAULT_MCP_QUERY_TIMEOUT_MS
}

impl Default for McpAccessConfig {
    fn default() -> Self {
        Self {
            read_only_enforced: true,
            allowed_profile_ids: Vec::new(),
            allow_all_non_prod: false,
            include_production_profiles: false,
            max_rows: DEFAULT_MCP_MAX_ROWS,
            query_timeout_ms: DEFAULT_MCP_QUERY_TIMEOUT_MS,
        }
    }
}

impl McpAccessConfig {
    /// Enforce all hard engine invariants (read-only lock, row cap, timeout cap).
    pub fn normalized(&self) -> Self {
        let mut deduped = Vec::with_capacity(self.allowed_profile_ids.len());
        for raw in &self.allowed_profile_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                continue;
            }
            if !deduped
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
            {
                deduped.push(trimmed.to_string());
            }
        }
        Self {
            read_only_enforced: true,
            allowed_profile_ids: deduped,
            allow_all_non_prod: self.allow_all_non_prod,
            include_production_profiles: self.include_production_profiles,
            max_rows: self.max_rows.clamp(1, HARD_MAX_ROWS),
            query_timeout_ms: self.query_timeout_ms.clamp(1_000, HARD_MAX_TIMEOUT_MS),
        }
    }

    /// Evaluate whether `profile` is permitted for MCP inspection and read-only querying.
    ///
    /// Security rule:
    /// - Production profiles are ALWAYS blocked unless BOTH `include_production_profiles == true`
    ///   AND `profile.profile_id` is explicitly in `allowed_profile_ids`.
    /// - Non-Production profiles are allowed if explicitly in `allowed_profile_ids`, or when
    ///   `allowed_profile_ids` is empty AND `allow_all_non_prod == true`.
    pub fn is_profile_allowed(&self, profile: &ConnectionConfig) -> bool {
        let id_str = profile.profile_id.to_string();
        let in_allowlist = self
            .allowed_profile_ids
            .iter()
            .any(|allowed| allowed.trim().eq_ignore_ascii_case(&id_str));

        if profile.environment.is_production() {
            self.include_production_profiles && in_allowlist
        } else if !self.allowed_profile_ids.is_empty() {
            in_allowlist
        } else {
            self.allow_all_non_prod
        }
    }

    /// Effective per-query row limit, clamped to `1..=500` and bounded by `self.max_rows`.
    pub fn effective_max_rows(&self, requested: Option<u32>) -> u32 {
        let configured = self.max_rows.clamp(1, HARD_MAX_ROWS);
        match requested {
            Some(req) => req.clamp(1, configured),
            None => configured,
        }
    }

    /// Effective per-query execution timeout in milliseconds (`1_000..=60_000`).
    pub fn effective_timeout_ms(&self) -> u64 {
        self.query_timeout_ms.clamp(1_000, HARD_MAX_TIMEOUT_MS)
    }
}

/// Non-secret profile summary returned by `list_profiles` and `cairn://profiles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpProfileSummary {
    pub id: String,
    pub name: String,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub read_only: bool,
}

impl McpProfileSummary {
    pub fn from_config(cfg: &ConnectionConfig) -> Self {
        Self {
            id: cfg.profile_id.to_string(),
            name: Redactor::redact(&cfg.name),
            engine: cfg.engine,
            environment: cfg.environment,
            // MCP always enforces read-only access on every exposed profile.
            read_only: true,
        }
    }
}

/// Outcome status for an MCP audit log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAuditStatus {
    Ok,
    Denied,
    Error,
}

/// Single redacted audit log entry recorded for every MCP operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAuditEntry {
    pub id: String,
    pub timestamp_utc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub status: McpAuditStatus,
    pub duration_ms: u64,
    pub summary: String,
}

/// Thread-safe redacted ring buffer retaining up to `MAX_MCP_AUDIT_ENTRIES` (100) entries.
#[derive(Debug, Default, Clone)]
pub struct McpAuditLog {
    entries: Arc<RwLock<VecDeque<McpAuditEntry>>>,
}

impl McpAuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(
        &self,
        method: impl Into<String>,
        tool_name: Option<String>,
        profile_id: Option<String>,
        status: McpAuditStatus,
        duration_ms: u64,
        summary: &str,
    ) {
        let entry = McpAuditEntry {
            id: Uuid::new_v4().to_string(),
            timestamp_utc: format_now_utc_iso8601(),
            method: sanitize_audit_field(&method.into(), 64),
            tool_name: tool_name.map(|t| sanitize_audit_field(&t, 64)),
            profile_id: profile_id.map(|p| sanitize_audit_field(&p, 64)),
            status,
            duration_ms,
            summary: sanitize_audit_field(summary, MAX_AUDIT_SUMMARY_CHARS),
        };
        if let Ok(mut guard) = self.entries.write() {
            guard.push_front(entry);
            while guard.len() > MAX_MCP_AUDIT_ENTRIES {
                guard.pop_back();
            }
        }
    }

    pub fn snapshot(&self) -> Vec<McpAuditEntry> {
        match self.entries.read() {
            Ok(guard) => guard.iter().cloned().collect(),
            Err(_) => Vec::new(),
        }
    }
}

fn sanitize_audit_field(raw: &str, max_chars: usize) -> String {
    let redacted = Redactor::redact(raw);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > max_chars {
        let mut out: String = collapsed.chars().take(max_chars).collect();
        out.push_str("...");
        out
    } else {
        collapsed
    }
}

/// Generate a cryptographically random 32-byte (64 lowercase hex character) Bearer token
/// backed by `ring::rand::SystemRandom` and wrapped in a zeroizing `SecretString`.
pub fn generate_bearer_token() -> CairnResult<SecretString> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| CairnError::internal("failed to generate CSPRNG MCP bearer token"))?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(SecretString::new(hex))
}

/// Format a masked preview of a Bearer token (e.g. `abcd••••wxyz`) without revealing the secret.
pub fn mask_bearer_token(token: &SecretString) -> String {
    let s = token.expose();
    let len = s.len();
    if len <= 8 {
        return "••••••••".to_string();
    }
    let prefix = &s[..4];
    let suffix = &s[len - 4..];
    format!("{prefix}••••••••{suffix}")
}

/// Constant-time byte-slice comparison to prevent timing side-channels when verifying Bearer tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Format the current UTC wall-clock timestamp as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`) without
/// pulling in any external date-time crate.
pub fn format_now_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_utc_iso8601(secs)
}

/// Convert UNIX epoch seconds to RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_unix_secs_utc_iso8601(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
